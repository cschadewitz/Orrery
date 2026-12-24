/**
 * Saved HTTPS connections in the connection dialog (#1646): a name and a daemon's `https://`
 * URL, for example a Linux host's tailnet ingress behind `tailscale serve` (#1644). The
 * credential comes through a file picker main owns and is kept in the system keychain; this
 * list only names connections and asks main to act on them. Connecting is an ordinary URL
 * connection: main finds the credential by the URL.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import type { HttpsConnectionsBridge, HttpsConnectionView } from "../../../src/daemon-connection.js";
import { Button, Chip, ConfigField, Text, textClass } from "../ui/index.js";

interface Draft {
  id?: string;
  name: string;
  url: string;
}

export function HttpsConnections({
  https,
  current,
  busy,
  startAdding,
  connect,
}: {
  https: HttpsConnectionsBridge;
  /** The URL the app is connected to now through a saved URL, if any. */
  current: string | undefined;
  busy: boolean;
  /** Open the form for a new connection, focused: Add a machine's Docker path (#1863). */
  startAdding?: boolean | undefined;
  connect(this: void, url: string): void;
}): JSX.Element {
  const [list, setList] = useState<HttpsConnectionView[]>([]);
  const [editing, setEditing] = useState<Draft>();
  const [armed, setArmed] = useState<string>();
  const [error, setError] = useState<string>();
  const [working, setWorking] = useState(false);
  const live = useRef(true);
  const nameInput = useRef<HTMLInputElement>(null);
  const disabled = busy || working;
  useEffect(() => {
    if (!startAdding) return;
    setEditing((current) => current ?? { name: "", url: "" });
  }, [startAdding]);
  useEffect(() => {
    if (startAdding && editing && !editing.id) nameInput.current?.focus();
    // Only when the Docker path opens the form, not on every keystroke.
  }, [startAdding, editing === undefined]);

  const refresh = async () => {
    const next = await https.list();
    if (live.current) setList(next);
  };
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  // Again once a connect ends: it can find that a saved credential no longer opens (#2378).
  useEffect(() => {
    if (!busy) void refresh();
  }, [busy]);

  const run = async <T,>(
    action: () => Promise<{ ok: true; value: T } | { ok: false; message: string }>,
    done?: (value: T) => void,
  ) => {
    setWorking(true);
    setError(undefined);
    const result = await action();
    if (!live.current) return;
    setWorking(false);
    if (!result.ok) {
      setError(result.message);
      return;
    }
    done?.(result.value);
    await refresh();
  };

  return (
    <section className="orrery-connection-stack" aria-labelledby="daemon-https-title">
      <h3 id="daemon-https-title" className={textClass("label-strong")}>
        HTTPS connections
      </h3>
      <Text style="caption" as="p">
        A daemon reached over HTTPS, such as a Linux host&apos;s tailnet ingress at https://machine.tailnet.ts.net.
        Issue a credential on the host with &quot;orrery auth issue &lt;name&gt; --preset client&quot;, save it to a
        file and import it here: it is kept in the system keychain and only ever sent to this URL.
      </Text>
      {list.length === 0 && !editing && (
        <Text style="caption" as="p">
          No HTTPS connections yet.
        </Text>
      )}
      {list.map((connection) => {
        const inUse = current === connection.url;
        return (
          <div key={connection.id} className="orrery-connection-stack">
            <Text style="body" as="p">
              {connection.name} <span className={textClass("mono-id")}>{connection.url}</span>
              {inUse ? " · connected" : ""}
            </Text>
            <div className="orrery-chips">
              <Chip>
                {connection.credentialUnreadable
                  ? "Saved credential can't be read"
                  : connection.hasCredential
                    ? "Credential in keychain"
                    : "No credential yet"}
              </Chip>
            </div>
            {connection.credentialUnreadable && (
              <Text style="caption" as="p">
                The credential saved on this computer can no longer be read. Import it again to connect.
              </Text>
            )}
            {armed === connection.id ? (
              <div className="orrery-dialog__actions">
                <Text style="caption" as="p">
                  Removes the connection and its stored credential from this computer. The credential stays valid on the
                  host until it expires; revoke it there with &quot;orrery auth revoke&quot;.
                </Text>
                <Button size="sm" onClick={() => setArmed(undefined)}>
                  Keep
                </Button>
                <Button
                  size="sm"
                  tone="danger"
                  disabled={disabled}
                  onClick={() =>
                    void run(
                      () => https.remove(connection.id),
                      () => setArmed(undefined),
                    )
                  }
                >
                  ✕ Remove connection
                </Button>
              </div>
            ) : (
              <div className="orrery-dialog__actions">
                <Button
                  size="sm"
                  tone="primary"
                  disabled={disabled || !connection.hasCredential || connection.credentialUnreadable === true}
                  disabledReason={
                    connection.credentialUnreadable
                      ? "Import the credential again first"
                      : connection.hasCredential
                        ? "Checking the daemon"
                        : "Import a credential first"
                  }
                  onClick={() => connect(connection.url)}
                >
                  Connect
                </Button>
                <Button
                  size="sm"
                  disabled={disabled || inUse}
                  disabledReason="Connect to another daemon first"
                  onClick={() => void run(() => https.importCredential(connection.id))}
                >
                  Import credential…
                </Button>
                {connection.hasCredential && (
                  <Button
                    size="sm"
                    disabled={disabled || inUse}
                    disabledReason="Connect to another daemon first"
                    onClick={() => void run(() => https.forgetCredential(connection.id))}
                  >
                    Forget credential
                  </Button>
                )}
                <Button
                  size="sm"
                  disabled={disabled || inUse}
                  disabledReason="Connect to another daemon first"
                  onClick={() => setEditing({ id: connection.id, name: connection.name, url: connection.url })}
                >
                  Edit
                </Button>
                <Button
                  size="sm"
                  disabled={disabled || inUse}
                  disabledReason="Connect to another daemon first"
                  onClick={() => setArmed(connection.id)}
                >
                  Remove
                </Button>
              </div>
            )}
          </div>
        );
      })}
      {editing ? (
        <div className="orrery-connection-stack" role="group" aria-label="HTTPS connection">
          <ConfigField label="Name" path="httpsConnection.name">
            {(control) => (
              <input
                {...control}
                ref={nameInput}
                className="orrery-input"
                value={editing.name}
                disabled={disabled}
                onChange={(event) => setEditing({ ...editing, name: event.target.value })}
              />
            )}
          </ConfigField>
          <ConfigField
            label="URL"
            path="httpsConnection.url"
            help={
              editing.id
                ? "Changing the URL forgets the saved credential: it was issued by the old host."
                : "https:// only, without credentials, query parameters or fragments."
            }
          >
            {(control) => (
              <input
                {...control}
                className={`orrery-input ${textClass("mono-id")}`}
                value={editing.url}
                placeholder="https://machine.tailnet.ts.net"
                disabled={disabled}
                onChange={(event) => setEditing({ ...editing, url: event.target.value })}
              />
            )}
          </ConfigField>
          <div className="orrery-dialog__actions">
            <Button size="sm" onClick={() => setEditing(undefined)}>
              Cancel
            </Button>
            <Button
              size="sm"
              tone="primary"
              disabled={disabled}
              onClick={() =>
                void run(
                  () =>
                    https.save({
                      ...(editing.id ? { id: editing.id } : {}),
                      name: editing.name.trim(),
                      url: editing.url.trim(),
                    }),
                  () => setEditing(undefined),
                )
              }
            >
              Save connection
            </Button>
          </div>
        </div>
      ) : (
        <div className="orrery-dialog__actions">
          <Button size="sm" disabled={disabled} onClick={() => setEditing({ name: "", url: "" })}>
            Add HTTPS connection
          </Button>
        </div>
      )}
      {error && (
        <Text style="caption" as="p" role="alert">
          {error}
        </Text>
      )}
    </section>
  );
}
