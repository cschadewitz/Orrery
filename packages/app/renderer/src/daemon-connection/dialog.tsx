/** Authenticated endpoint dialog with inline failures and explicit cancellation. */
import { useEffect, useRef, useState, type JSX } from "react";
import type {
  DaemonConnectionBridge,
  DaemonConnectionRequest,
  DaemonTargetSnapshot,
} from "../../../src/daemon-connection.js";
import { useTransientLayer } from "../layers-context.js";
import { Button, ConfigField, Text, textClass } from "../ui/index.js";
import { ConnectionProfiles } from "./profiles.js";
import { DockerMachineSteps } from "./docker-machine.js";
import { HttpsConnections } from "./https-connections.js";
import type { ConnectionIntent } from "./intent.js";
import { ConnectedServer } from "./server-update.js";

/** Whether the connection the app is set to is gone, rather than only interrupted. */
function useConnectionLost(): boolean {
  const connection = window.orrery?.connection;
  const [lost, setLost] = useState(() => connection?.read().state === "disconnected");
  useEffect(() => {
    if (!connection) return;
    const update = () => setLost(connection.read().state === "disconnected");
    const off = connection.subscribe(update);
    update();
    return off;
  }, [connection]);
  return lost;
}

export function ConnectionDialog({
  bridge,
  target,
  intent,
  close,
}: {
  bridge: DaemonConnectionBridge;
  target: DaemonTargetSnapshot;
  /** Opened for one purpose (#1233): "add-machine" starts in the profiles' Add a machine. */
  intent?: ConnectionIntent | undefined;
  close(this: void): void;
}): JSX.Element {
  // A profile's URL is its tunnel's local end: never something to edit or save by hand.
  const [url, setUrl] = useState(
    (target.source === "saved" || target.source === "env") && !target.profile ? target.url : "",
  );
  const [error, setError] = useState<string>();
  /** Where the last failure belongs: under the URL field, or under the profiles. */
  const [errorAt, setErrorAt] = useState<"url" | "profile" | "https">("url");
  const [busy, setBusy] = useState(false);
  /** Add a machine's Docker path (#1863): its steps and the HTTPS connection form, never SSH setup. */
  const [docker, setDocker] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const live = useRef(true);
  const dismiss = () => {
    bridge.cancel();
    close();
  };
  useTransientLayer(true, { name: "daemon-connection", close: dismiss });
  useEffect(() => {
    live.current = true;
    const previous = document.activeElement;
    // Adding a machine starts in its editor, which takes focus itself.
    if (intent !== "add-machine") input.current?.focus();
    return () => {
      live.current = false;
      if (previous instanceof HTMLElement) previous.focus();
    };
  }, []);
  const connect = async (value: DaemonConnectionRequest, at?: "https") => {
    setBusy(true);
    setError(undefined);
    setErrorAt(at ?? (value !== null && typeof value === "object" ? "profile" : "url"));
    const result = await bridge.connect(value);
    if (!live.current) return;
    setBusy(false);
    if (result.ok) close();
    else setError(result.message);
  };
  const lost = useConnectionLost();
  const reason = target.environmentOverride
    ? "ORRERY_DAEMON_URL controls this launch. Unset it and restart to change the daemon."
    : undefined;
  return (
    <div className="orrery-dialog-layer">
      <form
        className="orrery-dialog orrery-connection-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="daemon-connection-title"
        onSubmit={(event) => {
          event.preventDefault();
          if (!busy && !reason) void connect(url);
        }}
      >
        <h2 id="daemon-connection-title" className={`orrery-dialog__title ${textClass("title")}`}>
          Connect to a daemon
        </h2>
        <Text style="caption" as="p">
          Current source: {target.source}
          {target.profile ? ` (SSH profile ${target.profile.name})` : ""}. {reason}
        </Text>
        {bridge.profiles && !reason && (
          <ConnectionProfiles
            profiles={bridge.profiles}
            current={target.profile?.id}
            lost={lost}
            busy={busy}
            {...(intent === "add-machine" ? { startAddingMachine: true } : {})}
            connect={(id) => void connect({ profile: id })}
            signInAgain={(id) => void connect({ profile: id, signInAgain: true })}
            close={close}
            epoch={target.epoch}
            {...(bridge.https && bridge.dockerMachines ? { addDockerMachine: () => setDocker(true) } : {})}
          />
        )}
        {bridge.https && bridge.dockerMachines && docker && !reason && (
          <DockerMachineSteps
            done={() => {
              setDocker(false);
              input.current?.focus();
            }}
          />
        )}
        {target.profile && window.orrery?.serverUpdate ? (
          <ConnectedServer bridge={window.orrery.serverUpdate} />
        ) : (
          // A container reached any way says how it is updated, and is offered no update (#1866).
          window.orrery?.connection && <ConnectedServer />
        )}
        {bridge.https && !reason && (
          <HttpsConnections
            https={bridge.https}
            current={target.source === "saved" && !target.profile ? target.url : undefined}
            busy={busy}
            startAdding={docker}
            connect={(value) => void connect(value, "https")}
          />
        )}
        {error && errorAt === "https" && (
          <Text style="caption" as="p" role="alert">
            {error}
          </Text>
        )}
        {error && errorAt === "profile" && (
          <Text style="caption" as="p" role="alert">
            {error}
          </Text>
        )}
        <Text style="body" as="p">
          Or enter a daemon URL, for example the local end of an SSH tunnel you run yourself (http://127.0.0.1:6722).
          URL connections take their credential from ORRERY_DAEMON_TOKEN_FILE
          {bridge.https ? ", or from the saved HTTPS connection with the same URL" : ""}; never paste a token here.
        </Text>
        <ConfigField
          label="Daemon URL"
          path="daemonUrl"
          {...(error && errorAt === "url" ? { error } : {})}
          help="The current connection stays open until the new daemon has authenticated successfully."
        >
          {(control) => (
            <input
              {...control}
              ref={input}
              className={`orrery-input ${textClass("mono-id")}`}
              value={url}
              disabled={busy || Boolean(reason)}
              onChange={(event) => setUrl(event.target.value)}
            />
          )}
        </ConfigField>
        <div className="orrery-dialog__actions">
          <Button onClick={dismiss}>Cancel</Button>
          <Button
            disabled={busy || Boolean(reason)}
            disabledReason={reason ?? "Checking the daemon"}
            onClick={() => void connect(null)}
          >
            Use the bundled daemon
          </Button>
          <Button
            type="submit"
            tone="primary"
            disabled={busy || Boolean(reason)}
            disabledReason={reason ?? "Checking the daemon"}
          >
            {busy ? "Connecting…" : "Connect"}
          </Button>
        </div>
      </form>
    </div>
  );
}
