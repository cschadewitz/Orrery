/** Retain old drafts after an unsolicited identity change; never activate them on a new target. */
import { useEffect, useLayoutEffect, useRef, useState, type JSX, type ReactNode } from "react";
import type { DaemonConnectionBridge } from "../../../src/daemon-connection.js";
import { hasUpdateDrafts } from "../update-drafts.js";
import { Button, Text } from "../ui/index.js";
import { ConnectionDialog } from "./dialog.js";
import { takeConnectionIntent, type ConnectionIntent } from "./intent.js";

export function ConnectionBoundary({
  bridge,
  children,
}: {
  bridge: DaemonConnectionBridge;
  children: ReactNode;
}): JSX.Element {
  const [target, setTarget] = useState(() => bridge.read());
  const [active, setActive] = useState<number>();
  const [open, setOpen] = useState(false);
  const [intent, setIntent] = useState<ConnectionIntent>();
  const [replace, setReplace] = useState(false);
  const old = useRef<HTMLDivElement>(null);
  const notice = useRef<HTMLDivElement>(null);
  const changed = active !== undefined && target.epoch !== active;
  // Synchronize preload before mounting any resource effects, including layout effects.
  useLayoutEffect(() => {
    if (active === undefined) {
      bridge.activate(target.epoch);
      setActive(target.epoch);
    }
  }, [active, bridge, target.epoch]);
  useEffect(() => {
    const off = bridge.subscribe(setTarget);
    const show = bridge.onShow(() => {
      setIntent(takeConnectionIntent());
      setOpen(true);
    });
    setTarget(bridge.read());
    return () => {
      off();
      show();
    };
  }, [bridge]);
  // First unmount the old tree. Activate only in the next commit, after effect cleanup.
  useLayoutEffect(() => {
    if (changed && !hasUpdateDrafts()) setReplace(true);
  }, [changed, target.epoch]);
  useEffect(() => {
    if (!replace) return;
    bridge.activate(target.epoch);
    setActive(target.epoch);
    setReplace(false);
  }, [replace, bridge, target.epoch]);
  useLayoutEffect(() => {
    if (old.current) old.current.inert = changed;
  }, [changed]);
  useEffect(() => {
    if (changed && !replace) notice.current?.focus();
  }, [changed, replace]);
  return (
    <>
      {active !== undefined && !replace && (
        <div ref={old} key={active} className="orrery-connection-root">
          {children}
        </div>
      )}
      {changed && !replace && (
        <div className="orrery-dialog-layer">
          <div
            ref={notice}
            tabIndex={-1}
            className="orrery-dialog"
            role="dialog"
            aria-modal="true"
            aria-label="Daemon changed"
          >
            <Text style="body" as="p">
              The daemon changed or restarted. Pending edits still belong to the previous connection and cannot be sent
              to this one.
            </Text>
            <Button onClick={() => setReplace(true)}>Discard pending edits and load this daemon</Button>
          </div>
        </div>
      )}
      {open && (
        <ConnectionDialog
          bridge={bridge}
          target={target}
          {...(intent ? { intent } : {})}
          close={() => setOpen(false)}
        />
      )}
    </>
  );
}
