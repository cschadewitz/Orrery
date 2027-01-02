/**
 * Saved SSH connection profiles in the connection dialog (#874). The app opens the tunnel,
 * pins the server's host key and keeps the profile's credential in the OS keychain; this
 * list only names profiles and asks main to act on them. Nothing secret crosses the bridge:
 * main signs in on the first connect by having Orrery on the server issue a credential (#875),
 * and a credential imported by hand comes through a file picker that main owns.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import type {
  AgentSignInView,
  HostAgentView,
  LoginApprovalView,
  RemoteProfileInput,
  RemoteProfilesBridge,
  RemoteProfileView,
  ServerInspectionView,
  ServerSetupStepView,
  ServerSetupView,
  TailnetMachinesView,
  TailnetMachineView,
} from "../../../src/daemon-connection.js";
import { useTransientLayer } from "../layers-context.js";
import { profileBinding, setUpProfile } from "./profile-binding.js";
import { requestAddRemoteFromTailnet } from "../surface-requests.js";
import { Button, Chip, ConfigField, Text, textClass } from "../ui/index.js";

interface Draft {
  id?: string;
  name: string;
  destination: string;
  sshPort: string;
  identityFile: string;
  jumpDestination: string;
  jumpPort: string;
  remotePort: string;
  serverCommand: string;
  serverConfig: string;
  /** The preset its credential is issued with: owner only by the person's choice (#1740). */
  signIn: SignIn;
  /** Picked from the tailnet (#1226): bound to that node. Absent on an edit, which keeps it. */
  tailnet?: { node: string; name: string };
  /** An edit of a profile bound to a tailnet node: shown as such, and the binding is kept. */
  bound?: boolean;
}
type SignIn = "client" | "owner" | "viewer";
const signInOf = (profile: Pick<RemoteProfileView, "readOnly" | "owner">): SignIn =>
  profile.readOnly ? "viewer" : profile.owner ? "owner" : "client";

const EMPTY: Draft = {
  name: "",
  destination: "",
  sshPort: "",
  identityFile: "",
  jumpDestination: "",
  jumpPort: "",
  remotePort: "",
  serverCommand: "",
  serverConfig: "",
  signIn: "client",
};

function toInput(draft: Draft): RemoteProfileInput | string {
  const port = (value: string, label: string): number | undefined | string => {
    if (!value.trim()) return undefined;
    const n = Number(value);
    return Number.isInteger(n) && n >= 1 && n <= 65535 ? n : `${label} must be a port number from 1 to 65535.`;
  };
  const sshPort = port(draft.sshPort, "SSH port");
  if (typeof sshPort === "string") return sshPort;
  const remotePort = port(draft.remotePort, "Daemon port");
  if (typeof remotePort === "string") return remotePort;
  const jumpPort = port(draft.jumpPort, "Jump host port");
  if (typeof jumpPort === "string") return jumpPort;
  const identityFile = draft.identityFile.trim();
  const jump = draft.jumpDestination.trim();
  const serverCommand = draft.serverCommand.trim();
  const serverConfig = draft.serverConfig.trim();
  return {
    ...(draft.id ? { id: draft.id } : {}),
    name: draft.name.trim(),
    destination: draft.destination.trim(),
    ...(sshPort ? { sshPort } : {}),
    ...(identityFile ? { identityFile } : {}),
    // The jump host uses the same key file as the server; its own pin is kept beside the server's.
    ...(jump
      ? {
          jump: {
            destination: jump,
            ...(jumpPort ? { sshPort: jumpPort } : {}),
            ...(identityFile ? { identityFile } : {}),
          },
        }
      : {}),
    ...(remotePort ? { remotePort } : {}),
    ...(serverCommand ? { serverCommand } : {}),
    ...(serverConfig ? { serverConfig } : {}),
    ...(draft.signIn === "viewer" ? { readOnly: true } : {}),
    ...(draft.signIn === "owner" ? { owner: true } : {}),
    ...(draft.tailnet ? { tailnet: draft.tailnet } : {}),
  };
}

/** `user@host` with its host replaced, keeping the user the person typed. */
export function withHost(destination: string, host: string): string {
  const at = destination.lastIndexOf("@");
  return at > 0 ? `${destination.slice(0, at)}@${host}` : host;
}

/** Why a machine cannot be picked, or undefined when it can. */
export function machineUnavailable(machine: TailnetMachineView, settingUp: boolean): string | undefined {
  if (!machine.online) return "offline";
  if (settingUp && !machine.hostSupported) return "not Linux or Windows";
  return undefined;
}

const TAILNET_STATE: Record<Exclude<TailnetMachinesView["state"], "running" | "off">, string> = {
  absent: "Tailscale is not installed on this computer, so no machines from a tailnet are listed.",
  stopped: "Tailscale is not connected on this computer, so no machines from your tailnet are listed.",
  "signed-out": "Tailscale is signed out on this computer, so no machines from your tailnet are listed.",
  error: "Tailscale's list of machines could not be read on this computer.",
};

/** A Windows server whose account may not register a boot task (#1238): what that means for it. */
const LOGON_ONLY =
  " Its daemon starts when its account logs on there, not at boot, because that account may not register a task that starts at boot. To start it at boot, set it up again while that account is an administrator there (an administrator's SSH sessions on Windows are elevated).";

/** What a setup run came to, in a sentence; `alert` when the person has something to fix. */
export function setupSummary(
  profile: Pick<RemoteProfileView, "name" | "destination">,
  view: ServerSetupView,
): { text: string; alert: boolean } {
  const { setup, signIn } = view;
  switch (setup.kind) {
    case "ready":
      return signIn && !signIn.ok
        ? {
            text: `${profile.name} is set up as an Orrery server (v${setup.version ?? "?"}), but signing in failed: ${signIn.message}`,
            alert: true,
          }
        : {
            text: `${profile.name} is an Orrery server (v${setup.version ?? "?"}), and this computer is signed in.${setup.startsAt === "logon" ? LOGON_ONLY : ""}`,
            alert: false,
          };
    case "refused":
      return { text: `Orrery was not set up on ${profile.name}: ${setup.detail ?? ""}`, alert: true };
    case "failed":
      return {
        text: `Setting up ${profile.name} failed at "${setup.step ?? "?"}": ${setup.detail ?? ""} Everything it changed is back as it was; set it up again once this is fixed.`,
        alert: true,
      };
    case "mismatch":
      return {
        text: `${setup.detail ?? "The server reported a setup other than the one confirmed."} ${profile.name} was not changed and nothing signed in.`,
        alert: true,
      };
    case "no-python":
      return {
        text: `${profile.destination} has no python3. Install Python 3.8 or newer there, then set it up again.`,
        alert: true,
      };
    default:
      return {
        text: setup.detail
          ? `Setting up ${profile.name} could not confirm that everything is back as it was: ${setup.detail}`
          : `Setting up ${profile.name} did not report how it ended (the connection may have dropped). Set it up again: it first puts back anything an unfinished run changed.`,
        alert: true,
      };
  }
}

const STEP_RESULT: Record<ServerSetupStepView["result"], string> = {
  ok: "already done",
  changed: "done",
  repaired: "repaired",
  warning: "warning",
  refused: "refused",
  failed: "failed",
};

function credentialChip(profile: RemoteProfileView): string {
  if (!profile.hasCredential) return "Signs in on first connect";
  if (profile.credentialUnreadable)
    return profile.credentialImported ? "Imported credential can't be read" : "Saved sign-in can't be read";
  if (profile.credentialImported) return "Imported credential";
  return profile.readOnly ? "Signed in, read only" : profile.owner ? "Signed in as owner" : "Signed in";
}

export function ConnectionProfiles({
  profiles,
  current,
  lost = false,
  busy,
  startAddingMachine,
  connect,
  signInAgain,
  close,
  epoch,
  addDockerMachine,
}: {
  profiles: RemoteProfilesBridge;
  /** The profile the app is connected through now, if any. */
  current: string | undefined;
  /** That connection is gone: the app is still set to the profile, and not connected to it (#2680). */
  lost?: boolean;
  busy: boolean;
  /** Opened from Machines' "Add a machine" (#1233): start in that editor. */
  startAddingMachine?: boolean;
  connect(this: void, id: string): void;
  /** Connect, replacing a saved sign-in that cannot be read (#2378): only ever the person's click. */
  signInAgain?(this: void, id: string): void;
  /** Close the dialog, for a next step that goes on in another surface (#1233). */
  close?: () => void;
  /** The daemon connection's epoch as this dialog shows it: the workspace a next step is for. */
  epoch?: number;
  /**
   * Add a machine's Docker path (#1863), where saved HTTPS connections are offered: shows its
   * steps and the HTTPS connection form instead. Nothing on it sets a server up over SSH.
   */
  addDockerMachine?: (() => void) | undefined;
}): JSX.Element {
  const canSetUp = profiles.setUpServer !== undefined && profiles.inspectServer !== undefined;
  const adding = startAddingMachine === true && canSetUp;
  const [list, setList] = useState<RemoteProfileView[]>([]);
  const [editing, setEditing] = useState<Draft | undefined>(adding ? EMPTY : undefined);
  const [armed, setArmed] = useState<string>();
  const [error, setError] = useState<string>();
  const [notice, setNotice] = useState<string>();
  const [working, setWorking] = useState(false);
  /** A profile whose server is being set up, and what the last setup reported. */
  const [settingUp, setSettingUp] = useState<string>();
  const [steps, setSteps] = useState<ServerSetupStepView[]>([]);
  /** What the server was found to be, waiting for the person to confirm the setup. */
  const [confirming, setConfirming] = useState<{
    /** The profile as it was when its check started: what the person confirms setting up. */
    profile: RemoteProfileView;
    inspection: ServerInspectionView;
  }>();
  /** The editor was opened by "Add a machine": saving it also sets the server up. */
  const [addingMachine, setAddingMachine] = useState(adding);
  /** A machine this dialog just set up: what is left to do with it (#1233). */
  const [setUpNext, setSetUpNext] = useState<{ id: string; name: string; binding: string; node?: string }>();
  /** Tailscale SSH waits for the person to approve a connection (#1228). */
  const [approval, setApproval] = useState<LoginApprovalView>();
  /** The profile whose server's agents are shown (#1236). */
  const [agentsFor, setAgentsFor] = useState<string>();
  const live = useRef(true);
  /** Where focus goes when the next steps it was in are done (RULES.md 10). */
  const title = useRef<HTMLHeadingElement>(null);
  const unbound = (next: { name: string }) => {
    setSetUpNext(undefined);
    setError(
      `${next.name} was changed or removed after it was set up, so its next steps no longer apply. Set it up again from its profile.`,
    );
  };
  // A profile edited, replaced or removed under the same id is not the machine that was set up.
  useEffect(() => {
    if (!setUpNext) return;
    const saved = list.find((p) => p.id === setUpNext.id);
    if (!saved || profileBinding(saved) !== setUpNext.binding) unbound(setUpNext);
    // Re-checked whenever the list changes.
  }, [list]);
  /** Re-read just before acting: the next steps act only on the machine that was set up. */
  const stillBound = async (next: { id: string; name: string; binding: string }): Promise<boolean> => {
    const saved = (await profiles.list()).find((p) => p.id === next.id);
    if (!live.current) return false;
    if (saved && profileBinding(saved) === next.binding) return true;
    unbound(next);
    return false;
  };
  /** The armed removal row: Keep takes focus when it appears (RULES.md 17). */
  const armedRow = useRef<HTMLDivElement>(null);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  // Again once a connect ends: it can find that a saved sign-in could not be read (#2378).
  useEffect(() => {
    if (!busy) void profiles.list().then((views) => live.current && setList(views));
  }, [profiles, busy]);
  useEffect(() => profiles.onLoginApproval?.(setApproval), [profiles]);
  // Esc disarms the row first, through the layer stack, before it would close the dialog.
  useTransientLayer(armed !== undefined, { name: "daemon-profile-remove", close: () => setArmed(undefined) });
  useEffect(() => {
    if (armed) armedRow.current?.querySelector("button")?.focus();
  }, [armed]);

  const run = async <T,>(
    action: () => Promise<{ ok: true; value: T } | { ok: false; message: string }>,
    done?: (value: T) => void,
  ) => {
    setWorking(true);
    setError(undefined);
    setNotice(undefined);
    const result = await action();
    if (!live.current) return;
    setWorking(false);
    setApproval(undefined);
    if (!result.ok) {
      setError(result.message);
      return;
    }
    done?.(result.value);
    setList(await profiles.list());
  };
  const disabled = busy || working;
  const setUpServer = profiles.setUpServer;
  const inspectServer = profiles.inspectServer;
  const report = (profile: Pick<RemoteProfileView, "name" | "destination">, view: ServerSetupView) => {
    setSteps(view.setup.steps);
    const summary = setupSummary(profile, view);
    if (summary.alert) setError(summary.text);
    else setNotice(summary.text);
  };
  /** First, read only: what the person confirms. Nothing is enrolled or installed yet. */
  const setUp = (profile: RemoteProfileView) => {
    if (!inspectServer || !setUpServer) return;
    setConfirming(undefined);
    setSetUpNext(undefined);
    setSteps([]);
    void run(
      () => inspectServer(profile.id),
      (found) => {
        if (found.inspection) setConfirming({ profile, inspection: found.inspection });
        else if (found.setup) report(profile, { setup: found.setup });
      },
    );
  };
  const confirmSetUp = (carryBundle: boolean) => {
    if (!setUpServer || !confirming) return;
    const { profile, inspection } = confirming;
    setConfirming(undefined);
    setSettingUp(profile.id);
    setSteps([]);
    void run(
      () =>
        profile.tailnet
          ? setUpServer(profile.id, inspection.confirmation, { carryBundle })
          : setUpServer(profile.id, inspection.confirmation),
      (view) => {
        report(profile, view);
        const ready = view.setup.kind === "ready" && (!view.signIn || view.signIn.ok);
        setSetUpNext(undefined);
        if (!ready) return;
        // Bound to the profile that was confirmed, with only setup's own change to it: the
        // launcher in the confirmed directory as its server command, and no server config.
        // A saved profile that differs in anything else is not the machine that was set up.
        const expected = profileBinding(setUpProfile(profile, inspection));
        void profiles.list().then((views) => {
          if (!live.current) return;
          const saved = views.find((p) => p.id === profile.id);
          if (saved && profileBinding(saved) === expected)
            setSetUpNext({
              id: saved.id,
              name: saved.name,
              binding: expected,
              ...(saved.tailnet ? { node: saved.tailnet.node } : {}),
            });
          else unbound(profile);
        });
      },
    ).finally(() => live.current && setSettingUp(undefined));
  };

  return (
    <section className="orrery-connection-stack" aria-labelledby="daemon-profiles-title">
      <h3 ref={title} tabIndex={-1} id="daemon-profiles-title" className={textClass("label-strong")}>
        SSH profiles
      </h3>
      <Text style="caption" as="p">
        Orrery opens its own SSH tunnel with your keys or agent, pins the server&apos;s host key on the first connect,
        and signs in by having Orrery on the server issue this computer a credential, kept in the system keychain and
        renewed before it expires. Your ssh config is not used: enter the user, port and key here. The daemon stays on
        the server&apos;s loopback.
      </Text>
      {list.length === 0 && !editing && (
        <Text style="caption" as="p">
          No profiles yet.
        </Text>
      )}
      {list.map((profile) => (
        <div key={profile.id} className="orrery-connection-stack">
          <Text style="body" as="p">
            {profile.name} <span className={textClass("mono-id")}>{profile.destination}</span>
            {current === profile.id ? (lost ? " · disconnected" : " · connected") : ""}
          </Text>
          <div className="orrery-chips">
            {profile.tailnet && <Chip>On your tailnet</Chip>}
            <Chip>{credentialChip(profile)}</Chip>
            {profile.pendingRevocations ? (
              <Chip>
                {profile.pendingRevocations === 1
                  ? "1 old credential not revoked yet"
                  : `${profile.pendingRevocations} old credentials not revoked yet`}
              </Chip>
            ) : null}
            <Chip>
              {profile.hostKeyMissing
                ? "Pinned host key missing"
                : profile.hostKeyPinned
                  ? "Host key pinned"
                  : "Host key not pinned yet"}
            </Chip>
          </div>
          {profile.credentialUnreadable && (
            <Text style="caption" as="p">
              {profile.credentialImported
                ? "The credential imported for this profile could not be read from this computer's keychain. Connect again to retry, import it again, or use automatic sign-in."
                : `This computer's keychain did not open the saved sign-in. Connect to retry, or sign in again to have Orrery on ${profile.destination} issue a new one and revoke the old.`}
            </Text>
          )}
          {armed === profile.id ? (
            <div ref={armedRow} className="orrery-dialog__actions">
              <Text style="caption" as="p">
                Removes the profile, its pinned host key and its stored credential, and revokes the credential on the
                server when it can be reached.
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
                    () => profiles.remove(profile.id),
                    ({ revoke }) => {
                      setArmed(undefined);
                      if (revoke === "not-reached")
                        setNotice(
                          `Removed ${profile.name}. ${profile.destination} could not be reached, so its credential stays valid there until it expires. Revoke it there with "orrery auth revoke".`,
                        );
                    },
                  )
                }
              >
                ✕ Remove profile
              </Button>
            </div>
          ) : (
            <div className="orrery-dialog__actions">
              <Button
                size="sm"
                tone="primary"
                disabled={disabled}
                disabledReason="Checking the daemon"
                onClick={() => connect(profile.id)}
              >
                Connect
              </Button>
              {signInAgain && profile.credentialUnreadable && !profile.credentialImported && (
                <Button
                  size="sm"
                  disabled={disabled || current === profile.id}
                  disabledReason={current === profile.id ? "Connect to another daemon first" : "Checking the daemon"}
                  onClick={() => signInAgain(profile.id)}
                >
                  Sign in again
                </Button>
              )}
              <Button
                size="sm"
                disabled={disabled || current === profile.id}
                disabledReason="Connect to another daemon first"
                onClick={() => void run(() => profiles.importCredential(profile.id))}
              >
                Import credential…
              </Button>
              {setUpServer && inspectServer && (
                <Button
                  size="sm"
                  disabled={disabled || current === profile.id}
                  disabledReason="Connect to another daemon first"
                  onClick={() => setUp(profile)}
                >
                  Set up Orrery server
                </Button>
              )}
              {profiles.hostAgents && profile.hostKeyPinned && (
                <Button
                  size="sm"
                  disabled={disabled}
                  aria-expanded={agentsFor === profile.id}
                  onClick={() => setAgentsFor(agentsFor === profile.id ? undefined : profile.id)}
                >
                  Agents
                </Button>
              )}
              {profile.credentialImported && (
                <Button
                  size="sm"
                  disabled={disabled || current === profile.id}
                  disabledReason="Connect to another daemon first"
                  onClick={() => void run(() => profiles.useAutomaticSignIn(profile.id))}
                >
                  Use automatic sign-in
                </Button>
              )}
              <Button
                size="sm"
                disabled={disabled || current === profile.id}
                disabledReason="Connect to another daemon first"
                onClick={() =>
                  setEditing({
                    id: profile.id,
                    name: profile.name,
                    destination: profile.destination,
                    sshPort: profile.sshPort ? String(profile.sshPort) : "",
                    identityFile: profile.identityFile ?? "",
                    jumpDestination: profile.jump?.destination ?? "",
                    jumpPort: profile.jump?.sshPort ? String(profile.jump.sshPort) : "",
                    remotePort: String(profile.remotePort),
                    serverCommand: profile.serverCommand ?? "",
                    serverConfig: profile.serverConfig ?? "",
                    signIn: signInOf(profile),
                    ...(profile.tailnet ? { bound: true } : {}),
                  })
                }
              >
                Edit
              </Button>
              {(profile.hostKeyPinned || profile.hostKeyMissing) && (
                <Button
                  size="sm"
                  disabled={disabled || (current === profile.id && !lost)}
                  disabledReason="Connect to another daemon first"
                  onClick={() => void run(() => profiles.forgetHostKey(profile.id))}
                >
                  Forget host key
                </Button>
              )}
              <Button
                size="sm"
                disabled={disabled || current === profile.id}
                disabledReason="Connect to another daemon first"
                onClick={() => setArmed(profile.id)}
              >
                Remove
              </Button>
            </div>
          )}
        </div>
      ))}
      {agentsFor && profiles.hostAgents && (
        <HostAgents
          key={agentsFor}
          profiles={profiles}
          profileId={agentsFor}
          name={list.find((p) => p.id === agentsFor)?.name ?? "this machine"}
        />
      )}
      {editing ? (
        <ProfileEditor
          draft={editing}
          disabled={disabled}
          settingUp={addingMachine}
          focusFirst={adding}
          {...(profiles.tailnetMachines ? { tailnetMachines: profiles.tailnetMachines } : {})}
          cancel={() => {
            setEditing(undefined);
            setAddingMachine(false);
          }}
          save={(draft) => {
            const input = toInput(draft);
            if (typeof input === "string") {
              setError(input);
              return;
            }
            void run(
              () => profiles.save(input),
              (view) => {
                setEditing(undefined);
                if (addingMachine) setUp(view);
                setAddingMachine(false);
              },
            );
          }}
        />
      ) : (
        <div className="orrery-dialog__actions">
          <Button
            size="sm"
            disabled={disabled}
            onClick={() => {
              setAddingMachine(false);
              setEditing(EMPTY);
            }}
          >
            Add profile…
          </Button>
          {setUpServer && inspectServer && (
            <Button
              size="sm"
              disabled={disabled}
              onClick={() => {
                setAddingMachine(true);
                setEditing(EMPTY);
              }}
            >
              Add a machine…
            </Button>
          )}
          {addDockerMachine && (
            <Button size="sm" disabled={disabled} onClick={addDockerMachine}>
              Running in Docker…
            </Button>
          )}
        </div>
      )}
      {addingMachine && editing && (
        <Text style="caption" as="p">
          Saving checks the machine over SSH and shows you its host keys, the account and what will be installed. Once
          you confirm, it sets the machine up as a managed Orrery server: this version&apos;s signed server bundle and a
          systemd user service (on Windows, a scheduled task), then signs this computer in. It refuses a machine that
          already has an Orrery it did not install. Linux x64 with Python 3.8 or newer, or Windows x64 with its OpenSSH
          Server on.
        </Text>
      )}
      {addingMachine && editing && addDockerMachine && (
        <div className="orrery-dialog__actions">
          <Button
            size="sm"
            disabled={disabled}
            onClick={() => {
              setEditing(undefined);
              setAddingMachine(false);
              addDockerMachine();
            }}
          >
            Running in Docker instead…
          </Button>
        </div>
      )}
      {confirming && (
        <ServerConfirmation
          inspection={confirming.inspection}
          name={confirming.profile.name}
          carries={confirming.profile.tailnet !== undefined}
          disabled={disabled}
          confirm={confirmSetUp}
          cancel={() => setConfirming(undefined)}
        />
      )}
      {settingUp && (
        <Text style="caption" as="p" role="status">
          Setting up the Orrery server on {list.find((p) => p.id === settingUp)?.destination ?? "the machine"}. This
          takes a few minutes.
        </Text>
      )}
      {steps.length > 0 && (
        <ul aria-label="Server setup steps">
          {steps.map((step) => (
            <li key={step.step}>
              <Text style="caption" as="span">
                {step.step}: {STEP_RESULT[step.result]}
                {step.detail ? ` (${step.detail})` : ""}
              </Text>
            </li>
          ))}
        </ul>
      )}
      {setUpNext && !settingUp && (
        <SetUpNext
          name={setUpNext.name}
          disabled={disabled}
          connected={current === setUpNext.id}
          {...(profiles.hostAgents
            ? { showAgents: () => void stillBound(setUpNext).then((ok) => ok && setAgentsFor(setUpNext.id)) }
            : {})}
          connect={() => void stillBound(setUpNext).then((ok) => ok && connect(setUpNext.id))}
          {...(setUpNext.node !== undefined && close && window.orrery?.remotes?.enrollFromTailnet
            ? {
                addToWorkspace: () =>
                  void stillBound(setUpNext).then((ok) => {
                    if (!ok || setUpNext.node === undefined) return;
                    // What the picker checks before it uses this: the same profile binding, and
                    // the same daemon connection (the workspace this asks to add it to).
                    requestAddRemoteFromTailnet({
                      node: setUpNext.node,
                      profileId: setUpNext.id,
                      binding: setUpNext.binding,
                      epoch,
                    });
                    close();
                  }),
              }
            : {})}
          done={() => {
            setSetUpNext(undefined);
            title.current?.focus();
          }}
        />
      )}
      {approval && (
        <div className="orrery-connection-stack" role="alert">
          <Text style="caption" as="p">
            Tailscale SSH is waiting for you to approve the connection to{" "}
            {list.find((p) => p.id === approval.profileId)?.name ?? "this machine"}. The page is on{" "}
            <span className={textClass("mono-id")}>{approval.host}</span>.
          </Text>
          {profiles.openLoginApproval && (
            <div className="orrery-dialog__actions">
              <Button size="sm" tone="primary" onClick={() => void profiles.openLoginApproval?.(approval.profileId)}>
                Open approval page
              </Button>
            </div>
          )}
        </div>
      )}
      {error && (
        <Text style="caption" as="p" role="alert">
          {error}
        </Text>
      )}
      {notice && (
        <Text style="caption" as="p" role="status">
          {notice}
        </Text>
      )}
    </section>
  );
}

/**
 * What is left after "Add a machine" set a server up (#1233): its agents, its own configuration
 * and this workspace's delegation to it. Each is the surface that already does it; this only
 * puts them in order, so a new machine is never left half set up without saying what remains.
 */
function SetUpNext({
  name,
  disabled,
  connected,
  showAgents,
  addToWorkspace,
  connect,
  done,
}: {
  name: string;
  disabled: boolean;
  connected: boolean;
  showAgents?: () => void;
  /** Configuration's "Add from your tailnet" on this machine, in the daemon connected now. */
  addToWorkspace?: () => void;
  connect(this: void): void;
  done(this: void): void;
}): JSX.Element {
  return (
    <div className="orrery-connection-stack" role="group" aria-label={`Next steps for ${name}`}>
      <Text style="label-strong" as="p">
        Next steps for {name}
      </Text>
      <ol>
        <li>
          <Text style="caption" as="span">
            Install and sign in the agents it should run{showAgents ? " (Agents, below)" : ""}. Orrery carries each
            pinned agent from this computer.
          </Text>
        </li>
        <li>
          <Text style="caption" as="span">
            {addToWorkspace
              ? `To hand work to it from the workspace you are connected to now, add it there (Add to this workspace): Configuration, Remote daemons opens with ${name} picked. Review, save and apply the draft, then enroll it from its row.`
              : `To hand work to it from your workspace, add ${name} there under Configuration, Remote daemons, then enroll it.`}
          </Text>
        </li>
        <li>
          <Text style="caption" as="span">
            Connect to it. Under Configuration, its pushed repositories and installed agents are offered for its own
            configuration; save and apply them there.
          </Text>
        </li>
      </ol>
      <div className="orrery-dialog__actions">
        {showAgents && (
          <Button size="sm" disabled={disabled} onClick={showAgents}>
            Agents
          </Button>
        )}
        {addToWorkspace && (
          <Button size="sm" disabled={disabled} onClick={addToWorkspace}>
            Add to this workspace
          </Button>
        )}
        <Button
          size="sm"
          tone="primary"
          disabled={disabled || connected}
          disabledReason={connected ? "Already connected" : "Checking the daemon"}
          onClick={connect}
        >
          Connect to {name}
        </Button>
        <Button size="sm" tone="ghost" onClick={done}>
          Done
        </Button>
      </div>
    </div>
  );
}

/**
 * The agents Orrery can put on a managed server (#1236): each one's pinned version, whether that
 * exact install is there and whether it is signed in. Install carries the pinned packages from
 * this computer and shows the server config that runs the agent; Sign in runs the agent's own
 * device-code sign-in there, and shows the page's host and the code. Main opens the page. An
 * agent the person signs in themselves (Claude Code) gets the command to run there instead.
 */
export function HostAgents({
  profiles,
  profileId,
  name,
}: {
  profiles: RemoteProfilesBridge;
  profileId: string;
  name: string;
}): JSX.Element {
  const [agents, setAgents] = useState<HostAgentView[]>();
  const [working, setWorking] = useState<string>();
  const [error, setError] = useState<string>();
  const [settings, setSettings] = useState<{ agent: string; text: string }>();
  const [prompt, setPrompt] = useState<AgentSignInView>();
  const live = useRef(true);
  const refresh = async () => {
    const result = await profiles.hostAgents?.(profileId);
    if (!live.current || !result) return;
    if (result.ok) setAgents(result.value);
    else setError(result.message);
  };
  useEffect(() => {
    live.current = true;
    void refresh();
    return () => {
      live.current = false;
    };
  }, [profileId]);
  useEffect(
    () =>
      profiles.onAgentSignIn?.((next) => {
        if (next.profileId === profileId) setPrompt(next);
      }),
    [profiles, profileId],
  );
  const act = async (
    agent: string,
    action: () => Promise<{ ok: true } | { ok: false; message: string } | undefined> | undefined,
  ) => {
    setWorking(agent);
    setError(undefined);
    const result = await action();
    if (!live.current) return;
    setWorking(undefined);
    setPrompt(undefined);
    if (result && !result.ok) setError(result.message);
    await refresh();
  };
  return (
    <div className="orrery-connection-stack" role="group" aria-label={`Agents on ${name}`}>
      <Text style="caption" as="p">
        Agents on {name}. Installing copies the version this Orrery pins from this computer; signing in uses the
        agent&apos;s own sign-in, approved in your browser, and the sign-in stays on that machine.
      </Text>
      {!agents && !error && (
        <Text style="caption" as="p" role="status">
          Checking the machine…
        </Text>
      )}
      {agents?.map((agent) => (
        <div key={agent.agent} className="orrery-dialog__actions">
          <Text style="caption" as="span">
            {agent.name} {agent.version}:{" "}
            {agent.problem
              ? `not usable (${agent.problem})`
              : !agent.installed
                ? "not installed"
                : agent.signIn === "yourself"
                  ? "installed, you sign it in yourself"
                  : agent.signedIn === "yes"
                    ? "signed in"
                    : agent.signedIn === "no"
                      ? "not signed in"
                      : "sign-in unknown"}
          </Text>
          {!agent.installed && !agent.problem && (
            <Button
              size="sm"
              disabled={working !== undefined}
              onClick={() =>
                void act(agent.agent, async () => {
                  const result = await profiles.installHostAgent?.(profileId, agent.agent);
                  if (result?.ok) setSettings({ agent: agent.agent, text: result.value.settings });
                  return result;
                })
              }
            >
              {working === agent.agent ? "Installing…" : "Install"}
            </Button>
          )}
          {agent.installed && agent.signIn === "device-code" && agent.signedIn !== "yes" && (
            <Button
              size="sm"
              disabled={working !== undefined}
              onClick={() => void act(agent.agent, () => profiles.signInHostAgent?.(profileId, agent.agent))}
            >
              {working === agent.agent ? "Signing in…" : "Sign in"}
            </Button>
          )}
        </div>
      ))}
      {agents
        ?.filter((agent) => agent.installed && agent.signIn === "yourself")
        .map((agent) => (
          <div key={`${agent.agent}-sign-in`} className="orrery-connection-stack">
            <Text style="caption" as="p">
              Orrery does not sign {agent.name} in. Sign in with your own account on {name}: connect to it (for example
              with tailscale ssh) and run{agent.signInCommand ? ":" : " its auth login."}
            </Text>
            {agent.signInCommand && (
              <pre className={textClass("mono-id")} aria-label={`Sign-in command for ${agent.agent}`}>
                {agent.signInCommand}
              </pre>
            )}
          </div>
        ))}
      {prompt && (
        <div className="orrery-connection-stack" role="alert">
          <Text style="caption" as="p">
            {prompt.code ? (
              <>
                Enter the code <span className={textClass("mono-id")}>{prompt.code}</span>
                {prompt.host ? (
                  <>
                    {" "}
                    on <span className={textClass("mono-id")}>{prompt.host}</span>
                  </>
                ) : null}
                , then wait here.
              </>
            ) : (
              <>
                Sign in on <span className={textClass("mono-id")}>{prompt.host}</span>, then wait here.
              </>
            )}
          </Text>
          {prompt.host && profiles.openAgentSignIn && (
            <div className="orrery-dialog__actions">
              <Button
                size="sm"
                tone="primary"
                onClick={() => void profiles.openAgentSignIn?.(prompt.profileId, prompt.agent, prompt.attempt)}
              >
                Open sign-in page
              </Button>
            </div>
          )}
        </div>
      )}
      {settings && (
        <div className="orrery-connection-stack">
          <Text style="caption" as="p">
            To run it there, add this to the server&apos;s orrery.config.yaml (Settings &gt; Edit YAML after
            connecting), then apply it:
          </Text>
          <pre className={textClass("mono-id")} aria-label={`Server config for ${settings.agent}`}>
            {settings.text}
          </pre>
        </div>
      )}
      {error && (
        <Text style="caption" as="p" role="alert">
          {error}
        </Text>
      )}
    </div>
  );
}

/**
 * Everything a setup is confirmed for (#881 review), as the read-only inspection found it: the
 * host keys (not trusted for the profile until this is confirmed), the account it runs as,
 * and what it will install and do.
 */
function ServerConfirmation({
  inspection,
  name,
  carries,
  disabled,
  confirm,
  cancel,
}: {
  inspection: ServerInspectionView;
  name: string;
  /** A machine on the tailnet: this computer can carry the bundle to it (#1234). */
  carries: boolean;
  disabled: boolean;
  confirm(this: void, carryBundle: boolean): void;
  cancel(this: void): void;
}): JSX.Element {
  const { fingerprints } = inspection;
  const [carry, setCarry] = useState(true);
  return (
    <div className="orrery-connection-stack" role="group" aria-label="Confirm server setup">
      <Text style="label-strong" as="p">
        Set up {name} as an Orrery server?
      </Text>
      <Text style="caption" as="p">
        {inspection.advertised
          ? "Your tailnet's coordination server advertises these host keys for this machine, and the machine presented them. Confirming pins them. Tailnet Lock does not sign them."
          : inspection.firstUse
            ? "This server has not been connected to before. Check that these host keys are the server's own (ssh-keygen -lf on the server) before you confirm: confirming pins them."
            : "The server presented the host keys pinned for this profile."}
      </Text>
      <ul aria-label="Host keys">
        {fingerprints.server.map((key) => (
          <li key={`server ${key}`}>
            <Text style="caption" as="span">
              Server <span className={textClass("mono-id")}>{key}</span>
            </Text>
          </li>
        ))}
        {(fingerprints.jump ?? []).map((key) => (
          <li key={`jump ${key}`}>
            <Text style="caption" as="span">
              Jump host <span className={textClass("mono-id")}>{key}</span>
            </Text>
          </li>
        ))}
      </ul>
      <Text style="caption" as="p">
        As <span className={textClass("mono-id")}>{inspection.account}</span> on {inspection.destination}:{" "}
        {inspection.current
          ? `verify and repair Orrery ${inspection.current} in ${inspection.root}`
          : `install Orrery ${inspection.version} from its signed server bundle in ${inspection.root}`}
        {inspection.os === "windows"
          ? ", register and start its scheduled task (\\Orrery\\orrery-server: at boot, so it runs without a login, where the account may register that; otherwise at the account's logon, and the setup says so), then sign this computer in."
          : ", enable and start its systemd user service (with lingering, so it runs without a login), then sign this computer in."}
      </Text>
      {carries && (
        <ConfigField
          label="Bundle"
          path="setup.carryBundle"
          help="For a machine with no internet access. Turn this off to have the machine download and verify the bundle itself, for example when this computer says it does not trust Sigstore's current root yet."
        >
          {(control) => (
            <label className={textClass("caption")}>
              <input
                {...control}
                type="checkbox"
                checked={carry}
                disabled={disabled}
                onChange={(event) => setCarry(event.target.checked)}
              />
              Copy the signed bundle from this computer
            </label>
          )}
        </ConfigField>
      )}
      <div className="orrery-dialog__actions">
        <Button size="sm" onClick={cancel}>
          Cancel
        </Button>
        <Button size="sm" tone="primary" disabled={disabled} onClick={() => confirm(carries && carry)}>
          Set up
        </Button>
      </div>
    </div>
  );
}

/**
 * What a Windows machine needs before Orrery can reach it (#1238): its own OpenSSH Server, turned
 * on by a line the person runs there, told in full before they run it.
 */
function WindowsSshStep({
  machine,
  bootstrap,
}: {
  machine: string;
  bootstrap: NonNullable<TailnetMachineView["windowsSsh"]>;
}): JSX.Element {
  const [copied, setCopied] = useState(false);
  return (
    <div className="orrery-connection-stack" role="group" aria-label="Turn on OpenSSH on Windows">
      <Text style="label-strong" as="p">
        First, on {machine}: turn on its OpenSSH Server
      </Text>
      <Text style="caption" as="p">
        Tailscale SSH has no Windows server, so Orrery reaches a Windows machine through the OpenSSH Server that Windows
        ships. Windows Update installs and updates it; Orrery does not bundle it, and you maintain nothing for it beyond
        Windows Update. Run this once there, in an administrator PowerShell. It downloads Orrery&apos;s setup step for
        this version and runs it only if it is exactly the file this app ships (SHA-256 {bootstrap.sha256.slice(0, 12)}
        …).
      </Text>
      <Text style="caption" as="p">
        If the OpenSSH Server is already on, it changes nothing. Otherwise it lists each change and asks before making
        any: install the OpenSSH Server Windows feature, allow SSH over the Tailscale adapter and block it on every
        other network adapter, then start sshd automatically. A scheduled task adds adapters that appear later to that
        block and tries to stop sshd when it cannot. It refuses, changing nothing, if that block would not hold, for
        example when a policy turns local firewall rules off.
      </Text>
      <Text style="caption" as="p">
        This is best-effort repair, for a machine you trust on the networks it joins, not a Tailscale-only boundary.
        Setup blocks the adapters there are now and the task updates that later: at startup, or when an adapter appears,
        sshd can be running before the task has run, and until then only an address rule covers the new adapter, which
        checks where a connection comes from, not that it arrived over Tailscale. The task runs about every minute, but
        Windows does not promise when. If sshd is stopped, run the line again to recover.
      </Text>
      <pre
        className={`orrery-input ${textClass("mono-id")}`}
        aria-label="PowerShell command"
        style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}
      >
        {bootstrap.command}
      </pre>
      <div className="orrery-dialog__actions">
        <Button
          size="sm"
          onClick={() => {
            void navigator.clipboard?.writeText(bootstrap.command).then(() => setCopied(true));
          }}
        >
          {copied ? "Copied" : "Copy command"}
        </Button>
      </div>
    </div>
  );
}

function ProfileEditor({
  draft: initial,
  disabled,
  settingUp,
  focusFirst,
  tailnetMachines,
  save,
  cancel,
}: {
  draft: Draft;
  disabled: boolean;
  /** Opened by Add a machine: only a machine Orrery can set up may be picked. */
  settingUp: boolean;
  /** The dialog opened straight into this editor: its first field takes focus. */
  focusFirst?: boolean;
  tailnetMachines?: RemoteProfilesBridge["tailnetMachines"];
  save(this: void, draft: Draft): void;
  cancel(this: void): void;
}): JSX.Element {
  const [draft, setDraft] = useState(initial);
  const [tailnet, setTailnet] = useState<TailnetMachinesView>();
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (focusFirst) root.current?.querySelector<HTMLElement>("input, select")?.focus();
    // Once, when the dialog opens into it.
  }, []);
  // Only a new profile picks a machine; an edit keeps the node it is bound to.
  const picking = !initial.id && tailnetMachines !== undefined;
  useEffect(() => {
    if (!picking) return;
    let current = true;
    void tailnetMachines?.().then((result) => current && result.ok && setTailnet(result.value));
    return () => {
      current = false;
    };
  }, [picking, tailnetMachines]);
  const bound = draft.tailnet !== undefined || draft.bound === true;
  const picked =
    tailnet?.state === "running" ? tailnet.machines.find((m) => m.node === draft.tailnet?.node) : undefined;
  const pick = (node: string) => {
    const machine = tailnet?.state === "running" ? tailnet.machines.find((m) => m.node === node) : undefined;
    if (!machine) {
      const { tailnet: _unbound, ...rest } = draft;
      void _unbound;
      setDraft(rest);
      return;
    }
    setDraft({
      ...draft,
      name: draft.name.trim() ? draft.name : machine.hostName,
      destination: withHost(draft.destination.trim(), machine.name),
      jumpDestination: "",
      jumpPort: "",
      tailnet: { node: machine.node, name: machine.name },
    });
  };
  const field = (
    key: keyof Omit<Draft, "id" | "readOnly" | "tailnet" | "bound">,
    label: string,
    help: string,
    mono = true,
  ) => (
    <ConfigField label={label} path={`profiles.${key}`} help={help}>
      {(control) => (
        <input
          {...control}
          className={`orrery-input ${textClass(mono ? "mono-id" : "body")}`}
          value={draft[key]}
          disabled={disabled}
          onChange={(event) => setDraft({ ...draft, [key]: event.target.value })}
        />
      )}
    </ConfigField>
  );
  return (
    <div
      ref={root}
      className="orrery-connection-stack"
      role="group"
      aria-label={initial.id ? "Edit profile" : "New profile"}
    >
      {picking && tailnet && tailnet.state !== "off" && tailnet.state !== "running" && (
        <Text style="caption" as="p">
          {TAILNET_STATE[tailnet.state]}
        </Text>
      )}
      {picking && tailnet?.state === "running" && (
        <ConfigField
          label="Machine on your tailnet"
          path="profiles.tailnet"
          help={
            settingUp
              ? "A Linux or Windows machine that runs Tailscale. On Linux with Tailscale SSH on, its host keys come from your tailnet and nothing else needs to be installed there; Windows needs its own OpenSSH Server turned on first."
              : "Optional. The profile follows the machine if it is renamed or its address changes."
          }
        >
          {(control) => (
            <select
              {...control}
              className={`orrery-input ${textClass("mono-id")}`}
              value={draft.tailnet?.node ?? ""}
              disabled={disabled}
              onChange={(event) => pick(event.target.value)}
            >
              <option value="">None: enter the server</option>
              {tailnet.machines.map((machine) => {
                const unavailable = machineUnavailable(machine, settingUp);
                return (
                  <option key={machine.node} value={machine.node} disabled={unavailable !== undefined}>
                    {machine.name}
                    {unavailable ? ` (${unavailable})` : machine.sharedIn ? " (shared in)" : ""}
                  </option>
                );
              })}
            </select>
          )}
        </ConfigField>
      )}
      {settingUp && picked?.windowsSsh && <WindowsSshStep machine={picked.name} bootstrap={picked.windowsSsh} />}
      {field("name", "Name", "How this daemon is named in the app.", false)}
      {field(
        "destination",
        "Server",
        bound
          ? "user@machine. The machine stays the one picked from your tailnet."
          : "user@host, as you would pass it to ssh.",
      )}
      {field("sshPort", "SSH port", "Leave empty for 22.")}
      {field("identityFile", "Key file", "Optional full path to a private key. Empty: the keys your SSH agent offers.")}
      {!bound && field("jumpDestination", "Jump host", "Optional user@host to reach the server through.")}
      {!bound && field("jumpPort", "Jump host SSH port", "Leave empty for 22.")}
      {field("remotePort", "Daemon port", "The daemon's port on the server's loopback. Default 6722.")}
      {field(
        "serverCommand",
        "Server command",
        "Orrery's command line on the server, which issues this profile's credential. Leave empty for orrery on its PATH (a profile saved empty before 0.8.1 keeps using orrery), or enter a full path (with / on Windows too).",
      )}
      {field(
        "serverConfig",
        "Workspace config",
        "Optional full path to the daemon's config file on the server (with / on Windows too), when the daemon does not use the SSH user's default.",
      )}
      <ConfigField
        label="Sign in as"
        path="profiles.signIn"
        help="Client starts runs and steers only the ones it started. Owner can do everything, including Agents, Settings, secrets and standing rules: choose it only for your own server. Read only watches runs and plans and changes nothing. Changing this replaces the credential on the next connect."
      >
        {(control) => (
          <select
            {...control}
            className="orrery-input"
            value={draft.signIn}
            disabled={disabled}
            onChange={(event) => setDraft({ ...draft, signIn: event.target.value as SignIn })}
          >
            <option value="client">Client</option>
            <option value="owner">Owner (your own server)</option>
            <option value="viewer">Read only</option>
          </select>
        )}
      </ConfigField>
      <div className="orrery-dialog__actions">
        <Button size="sm" onClick={cancel}>
          Cancel
        </Button>
        <Button size="sm" tone="primary" disabled={disabled} onClick={() => save(draft)}>
          Save profile
        </Button>
      </div>
    </div>
  );
}
