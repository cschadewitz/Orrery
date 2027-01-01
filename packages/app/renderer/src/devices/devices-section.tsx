/**
 * Settings › Devices (#472, protocol 2.120, experimental flag `mobile-companion`): pair a phone,
 * see what is paired, rename it and revoke it.
 *
 * Pairing is four steps, and the section shows whichever one the pairing is at:
 *
 * 1. **Pair a phone** asks for a name and the address the phone reaches the daemon at, then
 *    calls `devices.pairBegin`. Its payload is drawn as a QR code for the Orrery app's own
 *    scanner. The payload carries a bearer token, so it lives in this component's state only:
 *    never in text on screen, a log, a preference or the clipboard.
 *    The code is drawn only until the payload's `expiresAt`: past it, the row says the code expired
 *    even before the next `devices.list` drops the pairing.
 * 2. The phone scans it and claims the pairing. `devices.list` then shows the pairing claimed,
 *    with the six-digit code the daemon derived from the phone's key.
 * 3. The owner compares that code with the one on the phone and presses **Codes match**, which
 *    sends it back in `devices.pairConfirm`. A phone that claimed with another key shows another
 *    code, which is the point of comparing.
 * 4. The phone collects its credential and the pairing becomes a device in the list.
 *
 * Everything here belongs to one daemon under one grant. A list read, or a `devices.pairBegin`,
 * that answers after the daemon target or the app's authority on it has moved is dropped, and
 * a move, or a refusal, clears the pairing form and every held payload: a QR code begun under
 * one grant is never drawn under another.
 *
 * The daemon pushes nothing about devices, so while a pairing is open the section reads
 * `devices.list` again every few seconds, and only then: a claim happens on the phone, and this
 * screen has no other way to learn of it. With no pairing open nothing is polled.
 *
 * Offered only when the daemon lists `devices.list`, which it does only with the flag on. Every
 * call needs `devices.manage`, which only the owner preset holds; a refusal is explained here
 * rather than hidden, because it is the credential, not the daemon, that is missing something.
 * Revoking has no way back, so it confirms on its own row (rule 17); cancelling a pairing does
 * not ask, because pairing again is the way back.
 *
 * Each active device also says whether it may send commands and whether it registered the
 * confirmation key (Face ID or passcode) they are signed with (#476, protocol 2.124), and the owner
 * switches it with `devices.setMode` (protocol 2.171): **Allow commands** or **Make read-only**.
 * Either sends the mode alone, never this row's artifact-body grant: the row may be stale, and the
 * daemon keeps the grant it holds when it sets the mode. Neither asks: the other button is the way
 * back. A phone without a confirmation key cannot be allowed commands, so that button says why it
 * is disabled instead of letting the daemon refuse. A daemon that lists `devices.setPolicy` but not
 * `devices.setMode` predates it: its `setPolicy` replaces the whole policy, and reading the grant to
 * send it back could restore one withdrawn since, so the button is disabled there with the reason
 * that the daemon needs an update, and nothing is sent.
 */
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type JSX } from "react";
import { CHROME_GLYPHS } from "@orrery/design";
import {
  AUTH_ERROR_CODES,
  DEVICES_LIST_METHOD,
  DEVICES_SET_MODE_METHOD,
  DEVICES_SET_POLICY_METHOD,
  type DevicePolicy,
  type DevicesListResult,
  type DevicesPairBeginResult,
  type DeviceView,
  type PairingView,
} from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useMethodPresent } from "../chrome/use-connection.js";
import { currentEditorTarget, sameEditorTarget } from "../config/configuration-adapter.js";
import { useTransientLayer } from "../layers-context.js";
import { Button, Chip, Text, textClass, useTick } from "../ui/index.js";
import { formatAbsolute } from "../ui/format-time.js";
import {
  COMMANDS_CONSEQUENCE,
  DAEMON_NEEDS_UPDATE,
  DEVICE_STATE,
  NO_CONFIRM_KEY,
  PAIRING_STATE,
  commandsLine,
  endpointProblem,
  groupedCode,
  lastSeenLine,
  platformLine,
  policyRefusal,
  qrModules,
  scopeSummary,
  suggestedEndpoint,
} from "./devices-model.js";
import "./devices.css";

/** How often the list is read again while a pairing is open: a person is waiting on the phone. */
export const PAIRING_POLL_MS = 2_000;

const sameTarget = (a: ReturnType<typeof currentEditorTarget>, b: ReturnType<typeof currentEditorTarget>) =>
  (a === undefined && b === undefined) || sameEditorTarget(a, b);

/** The daemon and the grant on it that a request is made under. Its answer counts only under the same. */
interface Binding {
  target: ReturnType<typeof currentEditorTarget>;
  authority: number | undefined;
}
const bindingNow = (): Binding => ({
  target: currentEditorTarget(window.orrery),
  authority: window.orrery.connection.read().authority,
});
const sameBinding = (a: Binding, b: Binding) => a.authority === b.authority && sameTarget(a.target, b.target);

/** What the section knows: the list, or why it has none. */
type Shown = { list?: DevicesListResult; refused?: "forbidden" | "failed"; message?: string };

const FORBIDDEN =
  "This app's credential cannot manage devices. Pairing, renaming and revoking need devices.manage, which only the owner credential holds. Connect with the owner credential to pair a phone. A lost phone can also be revoked on the daemon's computer with orrery devices revoke.";

export function DevicesSection(): JSX.Element | null {
  const offered = useMethodPresent(DEVICES_LIST_METHOD);
  const bridge = window.orrery.devices;
  const [shown, setShown] = useState<Shown>({});
  const [reload, setReload] = useState(0);
  const [pairing, setPairing] = useState(false);
  /** Payloads of the pairings begun here, by pairing id. Held in memory only, never shown as text. */
  const [payloads, setPayloads] = useState<ReadonlyMap<string, DevicesPairBeginResult>>(new Map());
  const pairButton = useRef<HTMLButtonElement>(null);
  const refresh = useCallback(() => setReload((n) => n + 1), []);
  const open = shown.list?.pairings.length ?? 0;

  useEffect(() => {
    const read = bridge?.list;
    if (!offered || !read) return;
    let current = true;
    let asked = 0;
    let observed = bindingNow();
    const load = () => {
      const ask = ++asked;
      const binding = bindingNow();
      void read().then((result) => {
        if (!current || ask !== asked) return;
        if (!sameBinding(binding, bindingNow())) return;
        if (result.ok) {
          setShown({ list: result.result });
          return;
        }
        // Refused: what was begun under the grant that is gone is not drawn again under the next.
        if ((AUTH_ERROR_CODES as readonly string[]).includes(result.error.code)) {
          setPayloads(new Map());
          setPairing(false);
        }
        setShown({
          refused: result.error.code === "AUTH_FORBIDDEN" ? "forbidden" : "failed",
          message: result.error.message,
        });
      });
    };
    load();
    // Another daemon or another grant (or none): nothing shown, and no payload, belongs to it.
    const moved = () => {
      const now = bindingNow();
      if (sameBinding(now, observed)) return;
      observed = now;
      setShown({});
      setPayloads(new Map());
      setPairing(false);
      load();
    };
    const unsubscribeTarget = window.orrery.daemonConnection?.subscribe(moved);
    const unsubscribeAuthority = window.orrery.connection.subscribe(moved);
    return () => {
      current = false;
      unsubscribeTarget?.();
      unsubscribeAuthority();
    };
  }, [offered, bridge, reload]);

  // Only while a pairing is open: the claim happens on the phone and nothing pushes it here.
  useEffect(() => {
    if (open === 0) return;
    const timer = setTimeout(refresh, PAIRING_POLL_MS);
    return () => clearTimeout(timer);
  }, [open, shown, refresh]);

  // A payload whose pairing has left the list (finished, voided, expired) is dropped at once.
  useEffect(() => {
    const list = shown.list;
    if (!list) return;
    setPayloads((held) => {
      const live = new Set(list.pairings.map((p) => p.pairingId));
      const kept = [...held].filter(([id]) => live.has(id));
      return kept.length === held.size ? held : new Map(kept);
    });
  }, [shown.list]);

  if (!offered || !bridge) return null;
  const list = shown.list;
  const forbidden = shown.refused === "forbidden";
  return (
    <section className="orrery-config__section orrery-devices" aria-label="Devices">
      <div className="orrery-config__layer-head">
        <Text style="heading" as="h2">
          Devices
        </Text>
        <Button tone="ghost" size="sm" onClick={refresh}>
          Refresh
        </Button>
      </div>
      <Text style="caption">
        Phones paired with this daemon. A paired phone reads runs and what needs attention over your tailnet, with its
        own credential. Allow commands and it can also cancel runs and answer continue-or-stop gates; other gates stay
        on the desktop. Revoke it here at any time.
      </Text>
      {forbidden ? (
        <Text style="caption" className="orrery-config__none" data-devices-forbidden="">
          {FORBIDDEN}
        </Text>
      ) : list === undefined ? (
        <Text style="caption" className="orrery-config__none">
          {shown.refused === "failed"
            ? `The devices could not be read: ${shown.message ?? "the daemon did not answer"}`
            : "Reading the devices…"}
        </Text>
      ) : (
        <>
          {pairing ? (
            <PairForm
              onCancel={() => {
                setPairing(false);
                setTimeout(() => pairButton.current?.focus());
              }}
              onBegun={(begun) => {
                setPayloads((held) => new Map(held).set(begun.pairingId, begun));
                setPairing(false);
                refresh();
              }}
            />
          ) : (
            <div className="orrery-config__remote-actions">
              <Button tone="primary" size="sm" ref={pairButton} onClick={() => setPairing(true)}>
                Pair a phone
              </Button>
            </div>
          )}
          {list.pairings.length > 0 && (
            <ul className="orrery-devices__list" aria-label="Pairings in progress">
              {list.pairings.map((view) => (
                <PairingItem
                  key={view.pairingId}
                  pairing={view}
                  begun={payloads.get(view.pairingId)}
                  onChanged={refresh}
                  onLeaveHoldingFocus={() => setTimeout(() => pairButton.current?.focus())}
                />
              ))}
            </ul>
          )}
          {list.devices.length === 0 ? (
            <Text style="caption" className="orrery-config__none">
              No phone is paired yet. Pair one to see runs and what needs attention on the phone. A phone only reads
              until you allow it commands here.
            </Text>
          ) : (
            <ul className="orrery-devices__list" aria-label="Paired devices">
              {list.devices.map((device) => (
                <DeviceItem
                  key={device.enrollmentId}
                  device={device}
                  onChanged={(updated) =>
                    setShown((was) =>
                      was.list
                        ? {
                            list: {
                              ...was.list,
                              devices: was.list.devices.map((d) =>
                                d.enrollmentId === updated.enrollmentId ? updated : d,
                              ),
                            },
                          }
                        : was,
                    )
                  }
                  onRevoked={refresh}
                />
              ))}
            </ul>
          )}
        </>
      )}
    </section>
  );
}

/** Name, address and visibility for a new pairing, then `devices.pairBegin`. */
function PairForm({
  onBegun,
  onCancel,
}: {
  onBegun: (begun: DevicesPairBeginResult) => void;
  onCancel: () => void;
}): JSX.Element {
  const ids = useId();
  const [label, setLabel] = useState("");
  const [endpoint, setEndpoint] = useState(() => suggestedEndpoint(window.orrery.daemonConnection?.read()));
  const suggested = useRef(endpoint);
  const [runs, setRuns] = useState<"all" | "owned">("all");
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const announce = useAnnounce();
  const nameRef = useRef<HTMLInputElement>(null);
  useEffect(() => nameRef.current?.focus(), []);
  useTransientLayer(!busy, { name: "device-pair-form", close: onCancel });

  const problem = endpointProblem(endpoint);
  const reason =
    label.trim() === "" ? "Name the phone first." : problem !== undefined ? "Enter the address first." : undefined;
  const submit = () => {
    const begin = window.orrery.devices?.pairBegin;
    setTouched(true);
    if (!begin || reason !== undefined) return;
    setBusy(true);
    setError(undefined);
    const binding = bindingNow();
    void begin({ label: label.trim(), endpoint: endpoint.trim(), scope: { workflows: "*", runs } }).then((result) => {
      // Begun on a daemon or under a grant this window has since left: its code is not this one's
      // to draw, and the form it came from is already gone. The pairing lapses at its expiry.
      if (!sameBinding(binding, bindingNow())) return;
      setBusy(false);
      if (!result.ok) {
        setError(result.error.message);
        announce(`Pairing was not started: ${result.error.message}`);
        return;
      }
      announce(`Pairing ${label.trim()} started. Scan the code with the Orrery app on the phone.`);
      onBegun(result.result);
    });
  };
  const showProblem = problem !== undefined && (touched || endpoint !== "");
  return (
    <form
      className="orrery-config__remote-form"
      aria-label="Pair a phone"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      <div className="orrery-devices__field">
        <label className={textClass("label-strong")} htmlFor={`${ids}-label`}>
          Name
        </label>
        <input
          id={`${ids}-label`}
          ref={nameRef}
          className={`orrery-input ${textClass("body")}`}
          autoComplete="off"
          maxLength={100}
          placeholder="Casey's phone"
          value={label}
          disabled={busy}
          aria-describedby={`${ids}-label-help`}
          onChange={(event) => setLabel(event.target.value)}
        />
        <Text style="caption" id={`${ids}-label-help`}>
          How the phone is listed here until you rename it.
        </Text>
      </div>
      <div className="orrery-devices__field">
        <label className={textClass("label-strong")} htmlFor={`${ids}-endpoint`}>
          Address the phone uses
        </label>
        <input
          id={`${ids}-endpoint`}
          className={`orrery-input ${textClass("mono-body")}${showProblem ? " orrery-input--invalid" : ""}`}
          spellCheck={false}
          autoComplete="off"
          inputMode="url"
          placeholder="https://machine.tailnet.ts.net"
          value={endpoint}
          disabled={busy}
          aria-invalid={showProblem || undefined}
          aria-describedby={`${ids}-endpoint-help${showProblem ? ` ${ids}-endpoint-error` : ""}`}
          onChange={(event) => setEndpoint(event.target.value)}
        />
        <Text style="caption" id={`${ids}-endpoint-help`}>
          {suggested.current !== "" && endpoint.trim() === suggested.current
            ? "The HTTPS address this app is connected to. Change it if the phone reaches the daemon somewhere else."
            : "The daemon's HTTPS address on your tailnet: the host's tailnet name behind tailscale serve, such as https://machine.tailnet.ts.net. The phone signs it when it pairs."}
        </Text>
        {showProblem && (
          <Text style="caption" className="orrery-config__remote-error" id={`${ids}-endpoint-error`}>
            {problem}
          </Text>
        )}
      </div>
      <fieldset className="orrery-config__remote-source" disabled={busy}>
        <legend className={textClass("label-strong")}>What the phone may see</legend>
        <label className={`orrery-config__remote-check ${textClass("body")}`}>
          <input type="radio" name={`${ids}-runs`} checked={runs === "all"} onChange={() => setRuns("all")} />
          Every run in every workflow
        </label>
        <label className={`orrery-config__remote-check ${textClass("body")}`}>
          <input type="radio" name={`${ids}-runs`} checked={runs === "owned"} onChange={() => setRuns("owned")} />
          Only the runs you started
        </label>
      </fieldset>
      {error !== undefined && (
        <Text style="caption" className="orrery-config__remote-error" data-devices-error="">
          {error}
        </Text>
      )}
      <div className="orrery-config__remote-actions">
        <Button
          tone="primary"
          size="sm"
          type="submit"
          disabled={busy || reason !== undefined}
          {...(reason ? { disabledReason: reason } : {})}
        >
          {busy ? "Starting pairing" : "Show pairing code"}
        </Button>
        <Button tone="ghost" size="sm" disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </form>
  );
}

/** The payload as a QR code, dark on light in both themes. Its text is never on screen. */
function PairingCode({ begun, label }: { begun: DevicesPairBeginResult; label: string }): JSX.Element {
  const [code] = useState(() => qrModules(JSON.stringify(begun.payload)));
  return (
    <svg
      className="orrery-devices__qr"
      role="img"
      aria-label={`Pairing code for ${label}. Scan it with the Orrery app on the phone.`}
      viewBox={`0 0 ${code.size} ${code.size}`}
      shapeRendering="crispEdges"
      data-devices-qr=""
    >
      <rect className="orrery-devices__qr-ground" width={code.size} height={code.size} />
      <path className="orrery-devices__qr-modules" d={code.path} />
    </svg>
  );
}

/** One pairing in progress, at whichever step it is. */
function PairingItem({
  pairing,
  begun,
  onChanged,
  onLeaveHoldingFocus,
}: {
  pairing: PairingView;
  begun: DevicesPairBeginResult | undefined;
  onChanged: () => void;
  onLeaveHoldingFocus: () => void;
}): JSX.Element {
  const [busy, setBusy] = useState<"confirm" | "cancel">();
  const [error, setError] = useState<string>();
  const announce = useAnnounce();
  const item = useRef<HTMLLIElement>(null);
  const now = useTick(true);
  const state = PAIRING_STATE[pairing.state];
  const expires = new Date(pairing.expiresAt);
  const device = pairing.device;

  // A pairing leaves the list when it finishes or lapses; focus on it goes back to Pair a phone.
  useLayoutEffect(() => {
    const element = item.current;
    return () => {
      if (element?.contains(document.activeElement)) onLeaveHoldingFocus();
    };
  }, [onLeaveHoldingFocus]);

  const confirm = () => {
    const send = window.orrery.devices?.pairConfirm;
    if (!send || !device) return;
    setBusy("confirm");
    setError(undefined);
    void send({ pairingId: pairing.pairingId, code: device.code }).then((result) => {
      setBusy(undefined);
      if (!result.ok) {
        setError(result.error.message);
        announce(`${pairing.label} was not confirmed: ${result.error.message}`);
      } else announce(`${pairing.label} confirmed. The phone is collecting its credential.`);
      onChanged();
    });
  };
  const cancel = () => {
    const revoke = window.orrery.devices?.revoke;
    if (!revoke) return;
    setBusy("cancel");
    setError(undefined);
    void revoke({ enrollmentId: pairing.enrollmentId }).then((result) => {
      setBusy(undefined);
      if (!result.ok) setError(result.error.message);
      else announce(`Pairing ${pairing.label} cancelled.`);
      onChanged();
    });
  };

  return (
    <li className="orrery-devices__item" ref={item} data-pairing={pairing.state}>
      <div className="orrery-config__layer-head">
        <Text style="label-strong">{pairing.label}</Text>
        <Chip glyph={state.glyph}>{state.word}</Chip>
      </div>
      {pairing.state === "open" &&
        (now >= expires.getTime() ? (
          // Past its expiry the code is refused by the daemon, so it is not shown while the next
          // list read catches up: one that fails (the daemon gone) would otherwise keep it here.
          <Text style="caption" data-devices-expired="">
            This pairing code expired at {formatAbsolute(expires, new Date(now))}. Cancel it and pair again.
          </Text>
        ) : begun ? (
          <div className="orrery-devices__pairing">
            <PairingCode begun={begun} label={pairing.label} />
            <Text style="body">
              Open the Orrery app on the phone and scan this code. It works once, until{" "}
              {formatAbsolute(expires, new Date(now))}.
            </Text>
          </div>
        ) : (
          <Text style="caption">
            Started in another window or before this one opened, so its code is not here. Scan it where it was started,
            or cancel it and pair again.
          </Text>
        ))}
      {pairing.state === "claimed" && device && (
        <>
          <Text style="body">
            {device.name} ({platformLine(device)}) scanned the code. Check that the phone shows the same six digits
            before you pair it. If they differ, cancel: another phone claimed this pairing.
          </Text>
          <span
            className={`orrery-devices__code ${textClass("display")}`}
            aria-label={`Code ${device.code.split("").join(" ")}`}
            data-devices-code=""
          >
            {groupedCode(device.code)}
          </span>
        </>
      )}
      {pairing.state === "confirmed" && (
        <Text style="body">Confirmed. The phone is collecting its credential and appears below once it has.</Text>
      )}
      {error !== undefined && (
        <Text style="caption" className="orrery-config__remote-error">
          {error}
        </Text>
      )}
      <div className="orrery-config__remote-actions">
        {pairing.state === "claimed" && device && (
          <Button tone="primary" size="sm" disabled={busy !== undefined} onClick={confirm}>
            {busy === "confirm" ? "Pairing" : "Codes match, pair it"}
          </Button>
        )}
        {pairing.state !== "confirmed" && (
          <Button tone="ghost" size="sm" disabled={busy !== undefined} onClick={cancel}>
            {busy === "cancel" ? "Cancelling" : "Cancel pairing"}
          </Button>
        )}
      </div>
    </li>
  );
}

/** One enrolled device: what it is, what it may see and do, when it was last seen; commands, rename and revoke. */
function DeviceItem({
  device,
  onChanged,
  onRevoked,
}: {
  device: DeviceView;
  onChanged: (device: DeviceView) => void;
  onRevoked: () => void;
}): JSX.Element {
  const [mode, setMode] = useState<"rest" | "rename" | "revoke">("rest");
  const [name, setName] = useState(device.label);
  const [busy, setBusy] = useState(false);
  /** The mode a `devices.setMode` in flight asks for. */
  const [switching, setSwitching] = useState<DevicePolicy["mode"]>();
  const [error, setError] = useState<string>();
  const announce = useAnnounce();
  const item = useRef<HTMLLIElement>(null);
  const restore = useRef<string | undefined>(undefined);
  const consequenceId = useId();
  const commandsId = useId();
  const canSetMode = useMethodPresent(DEVICES_SET_MODE_METHOD);
  /** A daemon from before 2.171: it has `devices.setPolicy` only, so the toggle waits for an update. */
  const legacy = useMethodPresent(DEVICES_SET_POLICY_METHOD) && !canSetMode;
  const nameId = useId();
  const now = new Date(useTick(true));
  const state = DEVICE_STATE[device.state];
  const active = device.state === "active";
  const noKey = device.confirmKeyFingerprint === undefined;
  const commands = device.policy.mode === "commands";
  const offerPolicy = active && (canSetMode || legacy);
  /** Why the toggle cannot be pressed, if it cannot. */
  const policyBlocked = legacy ? DAEMON_NEEDS_UPDATE : !commands && noKey ? NO_CONFIRM_KEY : undefined;

  const leave = (focus: "rename" | "revoke" | undefined) => {
    restore.current = focus;
    setMode("rest");
  };
  useTransientLayer(mode !== "rest" && !busy, {
    name: "device-row",
    close: () => leave(mode === "revoke" ? "revoke" : "rename"),
  });

  // Keep first and focused while asking; back on the control that opened the question after.
  useLayoutEffect(() => {
    const element = item.current;
    if (mode === "revoke") element?.querySelector<HTMLElement>("[data-device-keep]")?.focus();
    else if (mode === "rename") element?.querySelector<HTMLInputElement>("input")?.select();
    else if (restore.current) {
      element?.querySelector<HTMLElement>(`[data-device-${restore.current}]`)?.focus();
      restore.current = undefined;
    }
  }, [mode]);

  const rename = () => {
    const send = window.orrery.devices?.rename;
    const label = name.trim();
    if (!send || label === "" || label === device.label) return leave("rename");
    setBusy(true);
    setError(undefined);
    void send({ enrollmentId: device.enrollmentId, label }).then((result) => {
      setBusy(false);
      if (!result.ok) {
        setError(result.error.message);
        return;
      }
      announce(`Renamed to ${result.result.device.label}.`);
      onChanged(result.result.device);
      leave("rename");
    });
  };
  const switchMode = (mode: DevicePolicy["mode"]) => {
    const send = window.orrery.devices?.setMode;
    // Never `devices.setPolicy` in its place: that replaces the whole policy.
    if (!send || !canSetMode) {
      setError(DAEMON_NEEDS_UPDATE);
      return;
    }
    setSwitching(mode);
    setError(undefined);
    void send({ enrollmentId: device.enrollmentId, mode }).then((result) => {
      setSwitching(undefined);
      if (!result.ok) {
        const words = policyRefusal(result.error);
        setError(words);
        announce(`${device.label} was not changed. ${words}`);
        return;
      }
      announce(
        result.result.device.policy.mode === "commands"
          ? `${device.label} can now cancel runs and answer continue-or-stop gates. Other gates stay on the desktop.`
          : `${device.label} is read-only now.`,
      );
      onChanged(result.result.device);
    });
  };
  const revoke = () => {
    const send = window.orrery.devices?.revoke;
    if (!send) return;
    setBusy(true);
    setError(undefined);
    void send({ enrollmentId: device.enrollmentId }).then((result) => {
      setBusy(false);
      if (!result.ok) {
        setError(result.error.message);
        announce(`${device.label} was not revoked: ${result.error.message}`);
        return;
      }
      announce(`${device.label} revoked.`);
      setMode("rest");
      onRevoked();
    });
  };

  return (
    <li
      className={`orrery-devices__item${mode === "revoke" ? " orrery-devices__item--armed" : ""}`}
      ref={item}
      data-device={device.state}
    >
      <div className="orrery-config__layer-head">
        {mode === "rename" ? (
          <form
            className="orrery-devices__rename"
            aria-label={`Rename ${device.label}`}
            onSubmit={(event) => {
              event.preventDefault();
              rename();
            }}
          >
            <label className="orrery-visually-hidden" htmlFor={nameId}>
              New name
            </label>
            <input
              id={nameId}
              className={`orrery-input ${textClass("body")}`}
              maxLength={100}
              autoComplete="off"
              value={name}
              disabled={busy}
              onChange={(event) => setName(event.target.value)}
            />
            <Button tone="primary" size="sm" type="submit" disabled={busy || name.trim() === ""}>
              Save
            </Button>
            <Button tone="ghost" size="sm" disabled={busy} onClick={() => leave("rename")}>
              Cancel
            </Button>
          </form>
        ) : (
          <Text style="label-strong">{device.label}</Text>
        )}
        <Chip glyph={state.glyph}>{state.word}</Chip>
      </div>
      <span className={`orrery-config__path ${textClass("mono-id")}`}>
        {platformLine(device)} · {device.principal}
      </span>
      <Text style="caption">{scopeSummary(device.scope, device.policy)}</Text>
      {device.state !== "revoked" && (
        <Text style="caption" data-device-commands={device.policy.mode}>
          {commandsLine(device)}
        </Text>
      )}
      {offerPolicy && mode === "rest" && (
        <Text style="caption" id={commandsId}>
          {policyBlocked ?? COMMANDS_CONSEQUENCE}
        </Text>
      )}
      <Text style="caption">
        {device.state === "revoked" && device.revokedAt
          ? `Revoked ${formatAbsolute(new Date(device.revokedAt), now)}. ${lastSeenLine(device, now)}.`
          : `${lastSeenLine(device, now)}. Paired ${formatAbsolute(new Date(device.createdAt), now)}, ${
              device.state === "expired" ? "expired" : "expires"
            } ${formatAbsolute(new Date(device.expiresAt), now)}.`}
      </Text>
      {error !== undefined && (
        <Text style="caption" className="orrery-config__remote-error">
          {error}
        </Text>
      )}
      {mode === "revoke" && (
        <Text style="caption" id={consequenceId}>
          The phone loses access now: its credential is revoked, its open connections close and it gets no more alerts.
          To use it again, pair it again.
        </Text>
      )}
      {device.state !== "revoked" && mode !== "rename" && (
        <div className="orrery-config__remote-actions">
          {mode === "revoke" ? (
            <span
              role="group"
              className="orrery-config__remote-actions"
              aria-label={`Revoke ${device.label}?`}
              aria-describedby={consequenceId}
            >
              <Button size="sm" data-device-keep="" disabled={busy} onClick={() => leave("revoke")}>
                Keep
              </Button>
              <Button
                size="sm"
                tone="danger"
                disabled={busy}
                aria-label={`Confirm revoke of ${device.label}`}
                aria-describedby={consequenceId}
                onClick={revoke}
              >
                <span aria-hidden="true">{CHROME_GLYPHS.danger}</span> {busy ? "Revoking" : "Confirm revoke"}
              </Button>
            </span>
          ) : (
            <>
              {offerPolicy && (
                <Button
                  size="sm"
                  data-device-policy=""
                  aria-label={commands ? `Make ${device.label} read-only` : `Allow commands from ${device.label}`}
                  aria-describedby={commandsId}
                  disabled={switching !== undefined || policyBlocked !== undefined}
                  {...(policyBlocked ? { disabledReason: policyBlocked } : {})}
                  onClick={() => switchMode(commands ? "read-only" : "commands")}
                >
                  {switching === "commands"
                    ? "Allowing commands"
                    : switching === "read-only"
                      ? "Making read-only"
                      : commands
                        ? "Make read-only"
                        : "Allow commands"}
                </Button>
              )}
              {active && (
                <Button
                  tone="ghost"
                  size="sm"
                  data-device-rename=""
                  aria-label={`Rename ${device.label}`}
                  onClick={() => {
                    setName(device.label);
                    setError(undefined);
                    setMode("rename");
                  }}
                >
                  Rename
                </Button>
              )}
              <Button
                size="sm"
                data-device-revoke=""
                aria-label={`Revoke ${device.label}`}
                onClick={() => {
                  setError(undefined);
                  setMode("revoke");
                }}
              >
                Revoke
              </Button>
            </>
          )}
        </div>
      )}
    </li>
  );
}
