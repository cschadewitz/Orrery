/**
 * The coordinator's own enrollment of a remote daemon (#1898, protocol 2.89; incubating flag
 * `coordinator`), on a row of Remote daemons: what the coordinator's record says, and **Enroll for
 * the coordinator**, which has the daemon that owns this workspace pin the remote's host key (when
 * nothing is pinned yet) and have the remote issue the coordinator a credential of its own over the
 * verified ssh, with the read-only `coordinator` preset and an expiry. Delegation's enrollment is
 * never touched.
 *
 * Offered only for a row whose `remotes.list` view carries `purposes.coordinator` (2.95's enrollment
 * purposes), which a daemon sends only with the flag on; only then is `purpose: "coordinator"` sent.
 * Never gated on the minor: 2.89 landed after 2.92-2.99, so a daemon's version alone says nothing. A coordinator credential is never
 * pasted: where the daemon cannot have the remote issue it (`canIssue` false, on Windows) the form
 * says so and offers nothing. The linked daemon is then reached once it is listed under
 * `coordinator.linkedDaemons`.
 */
import { useEffect, useState, type JSX } from "react";
import type { RemotePurposeEnrollmentView, RemotesBindingResult, RemoteView } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useWritability } from "../chrome/use-connection.js";
import { Button, ConfigField, Text, textClass } from "../ui/index.js";

/** The row's coordinator enrollment (`purposes.coordinator`), or undefined when the daemon offers none. */
export function coordinatorEnrollment(remote: RemoteView): RemotePurposeEnrollmentView | undefined {
  return remote.purposes?.coordinator;
}

/** The coordinator enrollment as a chip word. */
export function coordinatorWord(view: RemotePurposeEnrollmentView): string {
  switch (view.state) {
    case "none":
      return "not enrolled";
    case "unreadable":
      return "record unreadable";
    case "enrolled":
      return view.routeCurrent ? "enrolled" : "route changed";
  }
}

/** One sentence on where the coordinator's enrollment stands. */
export function coordinatorLine(view: RemotePurposeEnrollmentView): string {
  if (view.state === "none")
    return "The coordinator does not reach it. Enroll it for the coordinator, then list it under coordinator.linkedDaemons.";
  if (view.state === "unreadable") return "The coordinator's enrollment record cannot be read. Enroll it again.";
  if (!view.routeCurrent)
    return "Its address changed since it was enrolled for the coordinator. Enroll it again before the coordinator reaches it.";
  const expiry = view.expiresAt ? `, expires ${view.expiresAt.slice(0, 10)}` : ", no recorded expiry";
  return `Enrolled for the coordinator ${view.enrolledAt.slice(0, 10)}: read-only credential ${view.credentialId}${expiry}.`;
}

export interface CoordinatorEnrollResult {
  remote: RemoteView;
  warnings: readonly string[];
}

export function CoordinatorEnrollForm({
  remote: listed,
  binds,
  onEnrolled,
  onCancel,
}: {
  remote: RemoteView;
  /** The daemon lists `remotes.binding`: the form enrolls exactly the remote it read. */
  binds: boolean;
  onEnrolled: (result: CoordinatorEnrollResult) => void;
  onCancel: () => void;
}): JSX.Element {
  const [hostKey, setHostKey] = useState("");
  const [jumpHostKey, setJumpHostKey] = useState("");
  const [rotate, setRotate] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | undefined>();
  const writable = useWritability();
  const announce = useAnnounce();
  const [bound, setBound] = useState<RemotesBindingResult | "failed">();
  useEffect(() => {
    const read = window.orrery.remotes?.binding;
    if (!binds || !read) return;
    let current = true;
    void read({ id: listed.id }).then((result) => current && setBound(result.ok ? result.result : "failed"));
    return () => {
      current = false;
    };
  }, [binds, listed.id]);
  const binding = bound !== undefined && bound !== "failed" ? bound : undefined;
  const remote = binding?.remote ?? listed;
  const view = coordinatorEnrollment(remote) ?? { state: "none" as const };
  const needsKey = remote.pinned.length === 0;
  const needsJumpKey = remote.jump !== undefined && remote.jumpPinned.length === 0;
  const reason = !writable.can
    ? writable.reason
    : binds && !binding
      ? bound === "failed"
        ? "This remote could not be read again. Refresh the list."
        : "Reading the remote…"
      : (needsKey && !hostKey.trim()) || (needsJumpKey && !jumpHostKey.trim())
        ? "Enter the host key fingerprint first."
        : undefined;
  const submit = () => {
    const enroll = window.orrery.remotes?.enroll;
    if (!enroll || reason !== undefined) return;
    setBusy(true);
    setError(undefined);
    void enroll({
      id: remote.id,
      purpose: "coordinator",
      ...(binding ? { expect: binding.binding } : {}),
      hostKeys: hostKey.trim() ? [hostKey.trim()] : [],
      jumpHostKeys: jumpHostKey.trim() ? [jumpHostKey.trim()] : [],
      ...(rotate ? { rotate: true } : {}),
    }).then((result) => {
      setBusy(false);
      if (!result.ok) {
        setError(result.error.message);
        announce(`Remote ${remote.id} was not enrolled for the coordinator: ${result.error.message}`);
        return;
      }
      announce(`Remote ${remote.id} enrolled for the coordinator.`);
      onEnrolled({ remote: result.result.remote, warnings: result.result.warnings });
    });
  };
  const keyFile = `auth/remotes/${remote.id}.known_hosts`;
  return (
    <form
      className="orrery-config__remote-form"
      aria-label={`Enroll remote ${remote.id} for the coordinator`}
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      <Text style="caption">
        The remote issues this workspace&apos;s coordinator its own credential over the verified ssh: read-only (runs,
        artifacts, workflows, plans and agents), with an expiry, apart from delegation&apos;s. It is never pasted, and
        delegation&apos;s enrollment is not changed.
      </Text>
      {needsKey && (
        <ConfigField
          label="Host key fingerprint"
          path={keyFile}
          help="As ssh-keygen -l prints it on the remote, from a source you already trust: SHA256: and 43 characters."
        >
          {(control) => (
            <input
              {...control}
              className={`orrery-input ${textClass("mono-body")}`}
              spellCheck={false}
              autoComplete="off"
              placeholder="SHA256:…"
              value={hostKey}
              disabled={busy}
              onChange={(event) => setHostKey(event.target.value)}
            />
          )}
        </ConfigField>
      )}
      {needsJumpKey && (
        <ConfigField
          label="Jump host key fingerprint"
          path={`${keyFile}.jump`}
          help={`The key of ${remote.jump}, the jump host, from a source you already trust.`}
        >
          {(control) => (
            <input
              {...control}
              className={`orrery-input ${textClass("mono-body")}`}
              spellCheck={false}
              autoComplete="off"
              placeholder="SHA256:…"
              value={jumpHostKey}
              disabled={busy}
              onChange={(event) => setJumpHostKey(event.target.value)}
            />
          )}
        </ConfigField>
      )}
      {view.state === "enrolled" && (
        <label className={`orrery-config__remote-check ${textClass("body")}`}>
          <input
            type="checkbox"
            checked={rotate}
            disabled={busy}
            onChange={(event) => setRotate(event.target.checked)}
          />
          Issue a new coordinator credential and retire the current one
        </label>
      )}
      {error !== undefined && (
        <Text style="caption" className="orrery-config__remote-error" data-remote-error="">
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
          {busy ? "Enrolling" : "Enroll for the coordinator"}
        </Button>
        <Button tone="ghost" size="sm" disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </form>
  );
}
