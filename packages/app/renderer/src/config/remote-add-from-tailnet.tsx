/**
 * Add a remote from your tailnet (#1229), on Config › Remote daemons: pick a machine from this
 * computer's tailnet list (the reader Add a machine uses, #1226), and **Add to configuration**
 * puts its `remotes:` entry into the configuration draft, optionally with its id added to a
 * pool, a new one included, and the agent that delegates to that pool when it has none (#1237). Nothing is written until the person reviews, saves and applies the draft
 * like any other change; then it is enrolled from the remote's row with the keys the tailnet
 * advertises. No YAML to copy (#1233). The field edits are `withRemote`'s, the planner the CLI
 * and the daemon share (`@orrery/core`, through `@orrery/protocol`): an id that already names
 * another machine, or a machine already configured under another id, adds nothing.
 *
 * The entry is filled from the machine: its MagicDNS name as the host, and, when a saved profile
 * is bound to that node, its user, SSH port and server command. The host stays the picked
 * machine's. At the click the tailnet is read again and the draft's target checked: a machine
 * that left or was renamed, or a draft for another daemon, adds nothing.
 *
 * Shown only with the experimental `tailnet-hosts` flag (the bridge's `enrollFromTailnet`) and a
 * configuration draft to edit.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import { hasPoolAgent, remoteIdFor, withPoolAgent, withRemote } from "@orrery/protocol";
import type { RemoteProfileView, TailnetMachinesView } from "../../../src/daemon-connection.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { withHost } from "../daemon-connection/profiles.js";
import { profileBinding } from "../daemon-connection/profile-binding.js";
import type { RemoteFromTailnetRequest } from "../surface-requests.js";
import { Button, ConfigField, Text, textClass } from "../ui/index.js";
import { useConfigurationStudio } from "./configuration-studio-context.js";

const REMOTE_ID = /^[a-z0-9][a-z0-9-]{0,62}$/;

const hostOf = (destination: string) => destination.slice(destination.lastIndexOf("@") + 1);
const isRecord = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

/** The ids of the draft's entries in one list (`remotes` or `pools`). */
function draftIds(config: unknown, key: "remotes" | "pools"): string[] {
  const list = isRecord(config) ? config[key] : undefined;
  return Array.isArray(list)
    ? list.flatMap((entry) => (isRecord(entry) && typeof entry.id === "string" ? [entry.id] : []))
    : [];
}

interface Draft {
  node: string;
  id: string;
  destination: string;
  sshPort?: number;
  serverCommand: string;
  /** A pool's id, `NEW_POOL`, or empty for none. */
  pool: string;
  newPool: string;
  /** The agent added for a pool that has none; without a workflow, none is added. */
  agent: string;
  workflow: string;
}

/** Not a pool id: ids have no spaces. */
const NEW_POOL = "new pool";
const poolOf = (d: Draft) => (d.pool === NEW_POOL ? d.newPool.trim() : d.pool);

const UNAVAILABLE: Record<Exclude<TailnetMachinesView["state"], "running" | "off">, string> = {
  absent: "Tailscale is not installed on this computer, so no machines from a tailnet are listed.",
  stopped: "Tailscale is not connected on this computer, so no machines from your tailnet are listed.",
  "signed-out": "Tailscale is signed out on this computer, so no machines from your tailnet are listed.",
  error: "Tailscale's list of machines could not be read on this computer.",
};

export function AddRemoteFromTailnet({
  onClose,
  request,
}: {
  onClose: () => void;
  /**
   * The connection dialog's "Add to this workspace" (#1233): the machine it set up is picked,
   * but only while its profile and the daemon connection are still the ones it was asked for.
   */
  request?: RemoteFromTailnetRequest;
}): JSX.Element | null {
  const studio = useConfigurationStudio();
  const announce = useAnnounce();
  const profiles = window.orrery.daemonConnection?.profiles;
  const read = profiles?.tailnetMachines;
  const [tailnet, setTailnet] = useState<TailnetMachinesView>();
  const [saved, setSaved] = useState<RemoteProfileView[]>([]);
  const [profilesRead, setProfilesRead] = useState(false);
  const [draft, setDraft] = useState<Draft>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [, setTick] = useState(0);
  useEffect(() => studio?.subscribe(() => setTick((n) => n + 1)), [studio]);
  useEffect(() => {
    let current = true;
    void read?.().then((result) => current && setTailnet(result.ok ? result.value : { state: "error" }));
    void profiles?.list().then((list) => {
      if (!current) return;
      setSaved(list);
      setProfilesRead(true);
    });
    return () => {
      current = false;
    };
  }, [read, profiles]);
  const picked = useRef(false);
  useEffect(() => {
    // Once both lists are read, so the entry is filled from the profile bound to that node.
    // (`pick` is defined below the early return, which these same conditions rule out.)
    if (picked.current || !request || !studio || tailnet?.state !== "running" || !profilesRead) return;
    picked.current = true;
    const profile = saved.find((p) => p.id === request.profileId);
    const sameWorkspace = window.orrery.daemonConnection?.read().epoch === request.epoch;
    const sameMachine =
      profile !== undefined && profileBinding(profile) === request.binding && profile.tailnet?.node === request.node;
    if (!sameWorkspace || !sameMachine) {
      setError(
        sameWorkspace
          ? "That machine's profile changed after it was set up, so nothing is picked. Pick a machine."
          : "This app is connected to another daemon than when you asked, so nothing is picked. Pick a machine.",
      );
      return;
    }
    // Filled from the profile that just passed the check, never another bound to the same node.
    pick(request.node, profile);
  });
  if (!studio || !read) return null;

  const machines = tailnet?.state === "running" ? tailnet.machines : [];
  const pools = draftIds(studio.value, "pools");
  /** `from`: the exact profile to fill from (a checked shortcut); otherwise the first bound to the node. */
  const pick = (node: string, from?: RemoteProfileView) => {
    setError(undefined);
    const machine = machines.find((m) => m.node === node);
    if (!machine) return setDraft(undefined);
    // A profile bound to this node knows the account and the server command set up there.
    const profile = from ?? saved.find((p) => p.tailnet?.node === node);
    setDraft({
      node,
      id: remoteIdFor(machine.name, new Set(draftIds(studio.value, "remotes"))),
      destination: withHost(profile?.destination ?? "", machine.name),
      ...(profile?.sshPort !== undefined ? { sshPort: profile.sshPort } : {}),
      serverCommand: profile?.serverCommand ?? "orrery",
      pool: "",
      newPool: pools.length ? "" : "builders",
      agent: "",
      workflow: "",
    });
  };
  const machine = draft ? machines.find((m) => m.node === draft.node) : undefined;
  const entry = (d: Draft, name: string) => ({
    id: d.id.trim(),
    name,
    destination: d.destination.trim(),
    ...(d.sshPort !== undefined ? { sshPort: d.sshPort } : {}),
    ...(d.serverCommand.trim() ? { serverCommand: d.serverCommand.trim() } : {}),
    // Bound to the picked node (#1229): delegation dials its current address, never the name.
    tailnet: { node: d.node, name: hostOf(d.destination.trim()) },
  });
  /** Why the plan adds nothing, or its edits. */
  const planFor = (d: Draft, name: string) => {
    const pool = poolOf(d);
    if (d.pool === NEW_POOL && pools.includes(pool)) return { refused: `There is a pool ${pool} already. Pick it.` };
    // `REMOTE_ID` first, so an empty name for a new pool is said rather than read as no pool.
    if (d.pool === NEW_POOL && !REMOTE_ID.test(pool))
      return { refused: "The new pool's name takes lowercase letters, digits and dashes." };
    const plan = withRemote(studio.value, entry(d, name), pool || undefined);
    if (plan.kind !== "edits")
      return { refused: plan.kind === "current" ? "This configuration already has this remote." : plan.reason };
    if (!pool || !d.workflow.trim()) return { edits: plan.edits };
    const agent = withPoolAgent(studio.value, {
      id: d.agent.trim() || pool,
      pool,
      workflow: d.workflow.trim(),
    });
    if (agent.kind === "conflict") return { refused: agent.reason };
    return { edits: agent.kind === "edits" ? [...plan.edits, ...agent.edits] : plan.edits };
  };
  const plan = draft && machine ? planFor(draft, machine.hostName) : undefined;
  const access = plan?.edits ? studio.editAccess(plan.edits) : undefined;
  const reason = !draft
    ? "Pick a machine first."
    : !REMOTE_ID.test(draft.id.trim())
      ? "The id takes lowercase letters, digits and dashes."
      : !machine || hostOf(draft.destination.trim()) !== machine.name
        ? "The server must stay the machine picked from your tailnet."
        : plan?.refused !== undefined
          ? plan.refused
          : studio.mode !== "form"
            ? "Switch the draft to Form to add a remote."
            : access && !access.allowed
              ? access.reason
              : undefined;

  const add = async () => {
    if (!draft || !machine || reason !== undefined) return;
    setBusy(true);
    setError(undefined);
    // Read again at the click: the machine must still be this node under the same name.
    const again = await read();
    setBusy(false);
    if (!again.ok || again.value.state !== "running") {
      setError("Your tailnet could not be read again, so nothing was added.");
      return;
    }
    const now = again.value.machines.find((m) => m.node === draft.node);
    if (!now || now.name !== machine.name) {
      setError(`${machine.name} is no longer that machine on your tailnet. Pick it again.`);
      return;
    }
    // Planned again on the draft as it is now; a draft for another daemon target refuses every edit.
    const result = planFor(draft, now.hostName);
    if (!result.edits) return setError(result.refused);
    const allowed = studio.editAccess(result.edits);
    if (!allowed.allowed) return setError(allowed.reason);
    if (studio.mode !== "form") return setError("Switch the draft to Form to add a remote.");
    studio.edit(result.edits);
    announce(
      `Remote ${draft.id.trim()} added to the draft${draft.pool ? ` and to pool ${poolOf(draft)}` : ""}. Review, save and apply it, then enroll it.`,
    );
    onClose();
  };

  return (
    <form
      className="orrery-config__remote-form"
      aria-label="Add a remote from your tailnet"
      onSubmit={(event) => {
        event.preventDefault();
        void add();
      }}
    >
      {tailnet === undefined ? (
        <Text style="caption">Reading your tailnet…</Text>
      ) : tailnet.state !== "running" ? (
        <Text style="caption">
          {tailnet.state === "off"
            ? "Machines from your tailnet are turned off. Turn on Tailnet hosts under Config, App preferences, and restart the app."
            : UNAVAILABLE[tailnet.state]}
        </Text>
      ) : (
        <>
          <ConfigField
            label="Machine on your tailnet"
            path="remotes"
            help="A machine running an Orrery daemon. Enrolling it from your tailnet needs Tailscale SSH there; otherwise enroll it with its fingerprint."
          >
            {(control) => (
              <select
                {...control}
                className={`orrery-input ${textClass("mono-id")}`}
                value={draft?.node ?? ""}
                disabled={busy}
                onChange={(event) => pick(event.target.value)}
              >
                <option value="">Pick a machine</option>
                {machines.map((m) => (
                  <option key={m.node} value={m.node}>
                    {m.name}
                    {m.sharedIn ? " (shared in)" : !m.tailscaleSsh ? " (no Tailscale SSH)" : ""}
                    {m.online ? "" : " (offline)"}
                  </option>
                ))}
              </select>
            )}
          </ConfigField>
          {draft && (
            <>
              <ConfigField label="Id" path="remotes.id" help="How agents and pools name this remote.">
                {(control) => (
                  <input
                    {...control}
                    className={`orrery-input ${textClass("mono-id")}`}
                    spellCheck={false}
                    autoComplete="off"
                    value={draft.id}
                    disabled={busy}
                    onChange={(event) => setDraft({ ...draft, id: event.target.value })}
                  />
                )}
              </ConfigField>
              <ConfigField
                label="Server"
                path="remotes.destination"
                help="user@machine. The machine stays the one picked from your tailnet."
              >
                {(control) => (
                  <input
                    {...control}
                    className={`orrery-input ${textClass("mono-id")}`}
                    spellCheck={false}
                    autoComplete="off"
                    value={draft.destination}
                    disabled={busy}
                    onChange={(event) => setDraft({ ...draft, destination: event.target.value })}
                  />
                )}
              </ConfigField>
              <ConfigField
                label="Server command"
                path="remotes.serverCommand"
                help="Orrery's command line on that machine, which issues this workspace's credential there. Filled from a saved profile for the machine when there is one."
              >
                {(control) => (
                  <input
                    {...control}
                    className={`orrery-input ${textClass("mono-id")}`}
                    spellCheck={false}
                    autoComplete="off"
                    value={draft.serverCommand}
                    disabled={busy}
                    onChange={(event) => setDraft({ ...draft, serverCommand: event.target.value })}
                  />
                )}
              </ConfigField>
              <ConfigField
                label="Add to pool"
                path="pools.remotes"
                help="Optional. Agents that target the pool can then delegate to this remote too, once it is enrolled."
              >
                {(control) => (
                  <select
                    {...control}
                    className={`orrery-input ${textClass("mono-id")}`}
                    value={draft.pool}
                    disabled={busy}
                    onChange={(event) => setDraft({ ...draft, pool: event.target.value })}
                  >
                    <option value="">No pool</option>
                    {pools.map((pool) => (
                      <option key={pool} value={pool}>
                        {pool}
                      </option>
                    ))}
                    <option value={NEW_POOL}>New pool…</option>
                  </select>
                )}
              </ConfigField>
              {draft.pool === NEW_POOL && (
                <ConfigField label="New pool" path="pools.id" help="How agents name the pool.">
                  {(control) => (
                    <input
                      {...control}
                      className={`orrery-input ${textClass("mono-id")}`}
                      spellCheck={false}
                      autoComplete="off"
                      value={draft.newPool}
                      disabled={busy}
                      onChange={(event) => setDraft({ ...draft, newPool: event.target.value })}
                    />
                  )}
                </ConfigField>
              )}
              {draft.pool && !hasPoolAgent(studio.value, poolOf(draft)) && (
                <>
                  <ConfigField
                    label="Workflow to run there"
                    path="agents.workflow"
                    help="The id of the workflow the pool's machines run for each step. It adds the agent that delegates to this pool. Leave it empty to add that agent yourself: until there is one, the remote cannot be enrolled."
                  >
                    {(control) => (
                      <input
                        {...control}
                        className={`orrery-input ${textClass("mono-id")}`}
                        spellCheck={false}
                        autoComplete="off"
                        value={draft.workflow}
                        disabled={busy}
                        onChange={(event) => setDraft({ ...draft, workflow: event.target.value })}
                      />
                    )}
                  </ConfigField>
                  <ConfigField
                    label="Agent id"
                    path="agents.id"
                    help="How your workflows name the agent that delegates to this pool. Empty: the pool's name."
                  >
                    {(control) => (
                      <input
                        {...control}
                        className={`orrery-input ${textClass("mono-id")}`}
                        spellCheck={false}
                        autoComplete="off"
                        placeholder={poolOf(draft)}
                        value={draft.agent}
                        disabled={busy}
                        onChange={(event) => setDraft({ ...draft, agent: event.target.value })}
                      />
                    )}
                  </ConfigField>
                </>
              )}
            </>
          )}
        </>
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
          Add to configuration
        </Button>
        <Button tone="ghost" size="sm" disabled={busy} onClick={onClose}>
          Cancel
        </Button>
      </div>
    </form>
  );
}
