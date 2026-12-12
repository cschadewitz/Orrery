/**
 * Remote daemons (#1206) on the Config surface: the delegation remotes the active configuration
 * names (`remotes:` and the `type: orrery-daemon` agents that use them), what each enrollment
 * record says, and **Enroll**, which has the daemon that owns this workspace pin the remote's
 * host key and prove, or have the remote issue, the credential.
 *
 * It is the route a workspace the desktop app set up in first-run admits: that workspace's fence
 * refuses `orrery remote enroll` from a separate CLI process, and only the daemon the app launched
 * may write there. The renderer never sees a token: it sends the fingerprint the person typed,
 * and a credential only when the person pastes one (where the daemon cannot have the remote
 * issue it, on Windows). Offered only when the daemon lists `remotes.list` and `remotes.enroll`.
 *
 * With the experimental `tailnet-hosts` flag (#1229), a remote is added from this computer's
 * tailnet into the configuration draft (`AddRemoteFromTailnet`), and enrolled with the host keys
 * the tailnet advertises for it in place of a typed fingerprint: main reads them at the moment
 * of the request and refuses when there are none, and the daemon refuses a server that presents
 * any other key. With the same flag, the draft's pools are listed under it, where a member is
 * drained and then removed from its pool (`PoolMembersDraft`, #1237).
 *
 * With the incubating `coordinator` flag on the daemon (#1898), a row also shows the coordinator's
 * own enrollment of the remote and **Enroll for the coordinator** (`CoordinatorEnrollForm`), which
 * makes it a linked daemon the coordinator can reach once `coordinator.linkedDaemons` lists it.
 */
import { useCallback, useEffect, useRef, useState, type JSX } from "react";
import {
  REMOTES_BINDING_METHOD,
  REMOTES_ENROLL_METHOD,
  REMOTES_LIST_METHOD,
  type RemotesBindingResult,
  type RemotesListResult,
  type RemoteView,
} from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useMethodPresent, useWritability } from "../chrome/use-connection.js";
import { Button, Chip, ConfigField, Text, textClass } from "../ui/index.js";
import { currentEditorTarget, sameEditorTarget } from "./configuration-adapter.js";
import { useConfigurationStudio } from "./configuration-studio-context.js";
import { AddRemoteFromTailnet } from "./remote-add-from-tailnet.js";
import { PoolMembersDraft } from "./pool-members-draft.js";
import {
  CoordinatorEnrollForm,
  coordinatorEnrollment,
  coordinatorLine,
  coordinatorWord,
} from "./remote-coordinator-enroll.js";
import { onSurfaceRequest, takeRemoteFromTailnetRequest, type RemoteFromTailnetRequest } from "../surface-requests.js";

const sameTarget = (a: ReturnType<typeof currentEditorTarget>, b: ReturnType<typeof currentEditorTarget>) =>
  (a === undefined && b === undefined) || sameEditorTarget(a, b);

/** The enrollment state as a chip word. */
function stateWord(remote: RemoteView): string {
  switch (remote.enrollment.state) {
    case "none":
      return "not enrolled";
    case "unreadable":
      return "record unreadable";
    case "enrolled":
      return remote.enrollment.routeCurrent ? "enrolled" : "route changed";
  }
}

/** One sentence on where the remote stands, for under its name. */
function stateLine(remote: RemoteView): string {
  const e = remote.enrollment;
  if (e.state === "none")
    return "Not enrolled. Delegation to it is refused until its host key is pinned and its credential is checked.";
  if (e.state === "unreadable") return "Its enrollment record cannot be read. Enroll it again.";
  if (!e.routeCurrent) return "Its address changed since it was enrolled. Enroll it again before delegating to it.";
  return `Enrolled ${e.enrolledAt.slice(0, 10)}, credential ${e.credentialId} ${e.issued ? "issued by the remote" : "saved here"}, answering for ${e.principalId}.`;
}

interface Draft {
  /** Where the server's host key comes from: typed, or advertised by this computer's tailnet. */
  source: "typed" | "tailnet";
  hostKey: string;
  jumpHostKey: string;
  credential: string;
  rotate: boolean;
}
const EMPTY: Draft = { source: "typed", hostKey: "", jumpHostKey: "", credential: "", rotate: false };

function EnrollForm({
  remote: listed,
  canIssue,
  binds,
  onEnrolled,
  onCancel,
}: {
  remote: RemoteView;
  canIssue: boolean;
  /** The daemon lists `remotes.binding` (#1229): the form enrolls exactly the remote it read. */
  binds: boolean;
  onEnrolled: (remote: RemoteView, warnings: readonly string[]) => void;
  onCancel: () => void;
}): JSX.Element {
  const [draft, setDraft] = useState<Draft>(EMPTY);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | undefined>();
  const writable = useWritability();
  const announce = useAnnounce();
  // The remote as the daemon resolves it now, and its binding: what the form shows is what the
  // daemon is asked to enroll, and it refuses if the remote changes before then (#1229).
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
  // Enrolling from the tailnet is offered only with a binding to hold it to.
  const fromTailnet = binds ? window.orrery.remotes?.enrollFromTailnet : undefined;
  const tailnet = fromTailnet !== undefined && draft.source === "tailnet";
  const needsKey = remote.pinned.length === 0 && !tailnet;
  const needsJumpKey = remote.jump !== undefined && remote.jumpPinned.length === 0;
  const needsCredential = !canIssue && !remote.credentialSaved;
  const missing =
    (needsKey && !draft.hostKey.trim()) ||
    (needsJumpKey && !draft.jumpHostKey.trim()) ||
    (needsCredential && !draft.credential.trim());
  const reason = !writable.can
    ? writable.reason
    : binds && !binding
      ? bound === "failed"
        ? "This remote could not be read again. Refresh the list."
        : "Reading the remote…"
      : missing
        ? needsCredential && !draft.credential.trim()
          ? "Paste the credential the remote issued first."
          : "Enter the host key fingerprint first."
        : undefined;
  const submit = () => {
    const enroll = window.orrery.remotes?.enroll;
    if (!enroll || reason !== undefined) return;
    setBusy(true);
    setError(undefined);
    const rest = {
      id: remote.id,
      ...(binding ? { expect: binding.binding } : {}),
      jumpHostKeys: draft.jumpHostKey.trim() ? [draft.jumpHostKey.trim()] : [],
      ...(draft.credential.trim() ? { credential: draft.credential } : {}),
      ...(draft.rotate && !draft.credential.trim() ? { rotate: true } : {}),
    };
    // From the tailnet, main reads the advertised keys itself: the renderer sends none.
    const sent =
      tailnet && binding
        ? fromTailnet({ ...rest, expect: binding.binding }).then((result) =>
            result.ok
              ? {
                  ok: true as const,
                  result: {
                    remote: result.result.remote,
                    warnings: [
                      `Pinned from the host keys your tailnet advertises for ${result.result.advertised.machine}: ${result.result.advertised.fingerprints.join(", ")}.`,
                      ...result.result.warnings,
                    ],
                  },
                }
              : result,
          )
        : enroll({ ...rest, hostKeys: draft.hostKey.trim() ? [draft.hostKey.trim()] : [] });
    void sent.then((result) => {
      setBusy(false);
      if (!result.ok) {
        setError(result.error.message);
        announce(`Remote ${remote.id} was not enrolled: ${result.error.message}`);
        return;
      }
      // The credential is not kept in the renderer a moment longer than the request.
      setDraft(EMPTY);
      announce(`Remote ${remote.id} enrolled.`);
      onEnrolled(result.result.remote, result.result.warnings);
    });
  };
  const keyFile = `auth/remotes/${remote.id}.known_hosts`;
  return (
    <form
      className="orrery-config__remote-form"
      aria-label={`Enroll remote ${remote.id}`}
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      {fromTailnet && (
        <fieldset className="orrery-config__remote-source" disabled={busy}>
          <legend className={textClass("label")}>Host key</legend>
          <label className={`orrery-config__remote-check ${textClass("body")}`}>
            <input
              type="radio"
              name={`remote-${remote.id}-source`}
              checked={draft.source === "typed"}
              onChange={() => setDraft({ ...draft, source: "typed" })}
            />
            Enter its fingerprint
          </label>
          <label className={`orrery-config__remote-check ${textClass("body")}`}>
            <input
              type="radio"
              name={`remote-${remote.id}-source`}
              checked={draft.source === "tailnet"}
              onChange={() => setDraft({ ...draft, source: "tailnet", hostKey: "" })}
            />
            Use the keys your tailnet advertises
          </label>
        </fieldset>
      )}
      {tailnet ? (
        <Text style="caption" data-remote-tailnet="">
          Your tailnet&apos;s coordination server advertises the host keys of {remote.destination}, as this
          computer&apos;s Tailscale reads them when you enroll. Enrollment pins them only if the server presents one of
          them, and refuses a machine shared in from another tailnet or one without Tailscale SSH. Tailnet Lock does not
          sign them.
        </Text>
      ) : (
        <Text style="caption">
          Get the fingerprint from a source you already trust, such as the remote&apos;s console or its administrator,
          not over the connection you are about to trust. On the remote: ssh-keygen -lf
          /etc/ssh/ssh_host_ed25519_key.pub
        </Text>
      )}
      {!tailnet && (
        <ConfigField
          label="Host key fingerprint"
          path={keyFile}
          help={
            needsKey
              ? "As ssh-keygen -l prints it: SHA256: and 43 characters. Enrollment pins exactly this key."
              : `Already pinned: ${remote.pinned.join(", ")}. Give it again only to check it.`
          }
        >
          {(control) => (
            <input
              {...control}
              className={`orrery-input ${textClass("mono-body")}`}
              spellCheck={false}
              autoComplete="off"
              placeholder="SHA256:…"
              value={draft.hostKey}
              disabled={busy}
              onChange={(event) => setDraft({ ...draft, hostKey: event.target.value })}
            />
          )}
        </ConfigField>
      )}
      {remote.jump !== undefined && (
        <ConfigField
          label="Jump host key fingerprint"
          path={`${keyFile}.jump`}
          help={
            needsJumpKey
              ? `The key of ${remote.jump}, the jump host, from a source you already trust.`
              : `Already pinned: ${remote.jumpPinned.join(", ")}.`
          }
        >
          {(control) => (
            <input
              {...control}
              className={`orrery-input ${textClass("mono-body")}`}
              spellCheck={false}
              autoComplete="off"
              placeholder="SHA256:…"
              value={draft.jumpHostKey}
              disabled={busy}
              onChange={(event) => setDraft({ ...draft, jumpHostKey: event.target.value })}
            />
          )}
        </ConfigField>
      )}
      <ConfigField
        label="Credential"
        path={`auth/remotes/${remote.id}.token`}
        help={
          canIssue
            ? remote.credentialSaved
              ? "A credential is saved for this remote and is used as it is. Paste another to replace it."
              : "Leave empty to have the remote issue one over the verified ssh, scoped to the workflows delegated to it. Or paste one it issued."
            : "On this computer the remote cannot issue the credential during enrollment. On the remote run orrery auth issue <name> --preset client --json and paste its output here. It is saved readable only by you."
        }
      >
        {(control) => (
          <textarea
            {...control}
            className={`orrery-input ${textClass("mono-body")}`}
            rows={2}
            spellCheck={false}
            autoComplete="off"
            value={draft.credential}
            disabled={busy}
            onChange={(event) => setDraft({ ...draft, credential: event.target.value })}
          />
        )}
      </ConfigField>
      {canIssue && remote.enrollment.state === "enrolled" && remote.enrollment.issued && (
        <label className={`orrery-config__remote-check ${textClass("body")}`}>
          <input
            type="checkbox"
            checked={draft.rotate}
            disabled={busy || draft.credential.trim() !== ""}
            onChange={(event) => setDraft({ ...draft, rotate: event.target.checked })}
          />
          Issue a new credential and retire the current one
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
          {busy ? "Enrolling" : "Enroll remote"}
        </Button>
        <Button tone="ghost" size="sm" disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </form>
  );
}

export function RemotesSection(): JSX.Element | null {
  const listed = useMethodPresent(REMOTES_LIST_METHOD);
  const enrolls = useMethodPresent(REMOTES_ENROLL_METHOD);
  const binds = useMethodPresent(REMOTES_BINDING_METHOD);
  const [shown, setShown] = useState<{ list?: RemotesListResult; failed: boolean }>({ failed: false });
  const [open, setOpen] = useState<string | undefined>();
  /** The remote whose coordinator enrollment form is open (#1898). */
  const [coordinatorOpen, setCoordinatorOpen] = useState<string | undefined>();
  const [warnings, setWarnings] = useState<{ id: string; lines: readonly string[] } | undefined>();
  const [reload, setReload] = useState(0);
  const studio = useConfigurationStudio();
  const [adding, setAdding] = useState(false);
  /** A machine the connection dialog's next steps asked to add (#1233). */
  const [request, setRequest] = useState<RemoteFromTailnetRequest>();
  const addRow = useRef<HTMLDivElement>(null);
  // Adding from the tailnet needs the flag (the bridge's tailnet enrollment) and a draft to edit.
  const canAdd =
    studio !== undefined &&
    window.orrery.remotes?.enrollFromTailnet !== undefined &&
    window.orrery.daemonConnection?.profiles?.tailnetMachines !== undefined;
  useEffect(() => {
    if (!canAdd) return;
    const take = () => {
      const next = takeRemoteFromTailnetRequest();
      if (next === undefined) return;
      // A newer request replaces whatever an open picker holds (it is keyed by the request).
      setRequest(next);
      setAdding(true);
    };
    take();
    return onSurfaceRequest(take);
  }, [canAdd]);
  const closeAdd = useCallback(() => {
    setAdding(false);
    setRequest(undefined);
    // The form leaves: focus goes back to the button that opened it, once it is drawn again.
    setTimeout(() => addRow.current?.querySelector("button")?.focus());
  }, []);
  const refresh = useCallback(() => setReload((n) => n + 1), []);
  useEffect(() => {
    const read = window.orrery.remotes?.list;
    if (!listed || !read) return;
    let current = true;
    let asked = 0;
    let observed = currentEditorTarget(window.orrery);
    const load = () => {
      const ask = ++asked;
      const target = currentEditorTarget(window.orrery);
      void read().then((result) => {
        if (!current || ask !== asked) return;
        if (!sameTarget(target, currentEditorTarget(window.orrery))) return;
        setShown(result.ok ? { list: result.result, failed: false } : { failed: true });
      });
    };
    load();
    // Another daemon or authority: what was shown is not this one's, so it goes before the next read.
    const unsubscribe = window.orrery.daemonConnection?.subscribe(() => {
      const target = currentEditorTarget(window.orrery);
      if (sameTarget(target, observed)) return;
      observed = target;
      setShown({ failed: false });
      setOpen(undefined);
      setCoordinatorOpen(undefined);
      setWarnings(undefined);
      setAdding(false);
      load();
    });
    return () => {
      current = false;
      unsubscribe?.();
    };
  }, [listed, reload]);
  if (!listed || !window.orrery.remotes) return null;
  const list = shown.list;
  return (
    <section className="orrery-config__section" aria-label="Remote daemons">
      <div className="orrery-config__layer-head">
        <Text style="heading" as="h2">
          Remote daemons
        </Text>
        <Button tone="ghost" size="sm" onClick={refresh}>
          Refresh
        </Button>
      </div>
      <Text style="caption">
        Daemons on other machines this workspace delegates steps to, from remotes: in the active configuration. Each one
        is enrolled once: its host key is pinned and its credential checked, and after that delegation needs nobody.
      </Text>
      {canAdd &&
        (adding ? (
          <AddRemoteFromTailnet key={request?.seq ?? 0} onClose={closeAdd} {...(request ? { request } : {})} />
        ) : (
          <div className="orrery-config__remote-actions" ref={addRow}>
            <Button tone="ghost" size="sm" onClick={() => setAdding(true)}>
              Add from your tailnet
            </Button>
          </div>
        ))}
      {list === undefined ? (
        <Text style="caption" className="orrery-config__none">
          {shown.failed ? "The remotes could not be read." : "Reading the remotes…"}
        </Text>
      ) : list.remotes.length === 0 ? (
        <Text style="caption" className="orrery-config__none">
          {canAdd
            ? "No remotes are configured. Add one from your tailnet, save and apply, then enroll it here. An agent with type: orrery-daemon delegates to it."
            : "No remotes are configured. Add one under remotes: and an agent with type: orrery-daemon in Raw, save and apply, then enroll it here."}
        </Text>
      ) : (
        <ul className="orrery-config__remotes" aria-label="Configured remotes">
          {list.remotes.map((remote) => {
            const coordinator = coordinatorEnrollment(remote);
            return (
              <li
                key={remote.id}
                className="orrery-config__remote"
                data-remote={remote.id}
                data-enrollment={remote.enrollment.state}
              >
                <div className="orrery-config__layer-head">
                  <Text style="label-strong">{remote.name}</Text>
                  <Chip>{stateWord(remote)}</Chip>
                </div>
                <span className={`orrery-config__path ${textClass("mono-id")}`}>
                  {remote.id} · {remote.destination}
                  {remote.sshPort !== undefined ? `:${remote.sshPort}` : ""}
                  {remote.jump !== undefined ? ` via ${remote.jump}` : ""}
                </span>
                <Text style="caption">{stateLine(remote)}</Text>
                <Text style="caption">
                  {remote.workflows.length
                    ? `Delegated workflows: ${remote.workflows.join(", ")}`
                    : "No agent delegates to it yet, so the remote cannot issue a credential for it."}
                </Text>
                {remote.pinned.length > 0 && (
                  <span className={`orrery-config__path ${textClass("mono-id")}`} data-remote-pinned="">
                    {remote.pinned.join(", ")}
                  </span>
                )}
                {warnings?.id === remote.id &&
                  warnings.lines.map((line) => (
                    <Text key={line} style="caption">
                      {line}
                    </Text>
                  ))}
                {enrolls && open !== remote.id && (
                  <div className="orrery-config__remote-actions">
                    <Button tone="ghost" size="sm" onClick={() => setOpen(remote.id)}>
                      {remote.enrollment.state === "none" ? `Enroll ${remote.id}` : `Enroll ${remote.id} again`}
                    </Button>
                  </div>
                )}
                {enrolls && open === remote.id && (
                  <EnrollForm
                    remote={remote}
                    canIssue={list.canIssue}
                    binds={binds}
                    onCancel={() => setOpen(undefined)}
                    onEnrolled={(updated, lines) => {
                      setOpen(undefined);
                      setWarnings(lines.length ? { id: updated.id, lines } : undefined);
                      setShown({
                        failed: false,
                        list: { ...list, remotes: list.remotes.map((r) => (r.id === updated.id ? updated : r)) },
                      });
                    }}
                  />
                )}
                {coordinator !== undefined && (
                  <div className="orrery-config__remote-coordinator" data-remote-coordinator={coordinator.state}>
                    <div className="orrery-config__layer-head">
                      <Text style="label">Coordinator</Text>
                      <Chip>{coordinatorWord(coordinator)}</Chip>
                    </div>
                    <Text style="caption">{coordinatorLine(coordinator)}</Text>
                    {enrolls && !list.canIssue && (
                      <Text style="caption">
                        On this computer the remote cannot issue the coordinator&apos;s credential during enrollment,
                        and a coordinator credential is never pasted.
                      </Text>
                    )}
                    {enrolls && list.canIssue && coordinatorOpen !== remote.id && (
                      <div className="orrery-config__remote-actions">
                        <Button tone="ghost" size="sm" onClick={() => setCoordinatorOpen(remote.id)}>
                          {coordinator.state === "none"
                            ? `Enroll ${remote.id} for the coordinator`
                            : `Enroll ${remote.id} for the coordinator again`}
                        </Button>
                      </div>
                    )}
                    {enrolls && list.canIssue && coordinatorOpen === remote.id && (
                      <CoordinatorEnrollForm
                        remote={remote}
                        binds={binds}
                        onCancel={() => setCoordinatorOpen(undefined)}
                        onEnrolled={({ remote: updated, warnings: lines }) => {
                          setCoordinatorOpen(undefined);
                          setWarnings(lines.length ? { id: updated.id, lines } : undefined);
                          setShown({
                            failed: false,
                            list: { ...list, remotes: list.remotes.map((r) => (r.id === updated.id ? updated : r)) },
                          });
                        }}
                      />
                    )}
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {/* Pools are dark behind the same flag as adding from the tailnet (#1237). */}
      {studio !== undefined && window.orrery.remotes?.enrollFromTailnet !== undefined && <PoolMembersDraft />}
    </section>
  );
}
