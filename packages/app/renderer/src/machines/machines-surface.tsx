/**
 * The Machines surface: every daemon the app can see at once, grouped by machine (#882).
 *
 * Four decisions worth knowing before changing anything here:
 *
 * - **One machine is focused; the rest are read-only.** Every other surface, and every write
 *   anywhere in the app, goes to the focused daemon. Here an unfocused machine's runs and
 *   asks are listed for reading only — a gate on it has no answer control, because answering
 *   it would be a write to a daemon the rest of the app is not looking at. **Focus** goes
 *   through `daemonConnection.connect`, the same path as the connection dialog: an
 *   authenticated probe, then the all-window draft check, then the swap.
 * - **A missing machine is never zero work.** What a machine last said stays on screen with
 *   the moment it went quiet ("Last heard …"), and a machine that has never answered says
 *   "Not read yet" rather than showing empty lists. The counts in the summary leave it out and
 *   say how many are unread.
 * - **The main process decides all of it.** Which machines exist, their connection state, their
 *   work and the five quiet seconds before a blip shows are `src/main/fleet.ts`; this file
 *   renders the snapshot it is handed and never reads a daemon itself.
 * - **It is a stack of content, so it scrolls at its root** (AGENTS.md, "Say where your
 *   screen scrolls").
 *
 * With the `tailnet-hosts` flag on, a managed server Orrery set up also lists its agents
 * (#1236, `machine-agents.tsx`), read only while this surface is open (`use-host-agents.ts`).
 * With the `tailnet-hosts` flag on, the focused machine also lists its remote pools (#1237,
 * `machine-pools.tsx`), read from it only while this surface is open (`use-pools.ts`).
 * The focused machine also shows its own CPU, memory, swap and disk headroom (#492,
 * `machine-resources.tsx`), read only while this surface is open (`use-host-resources.ts`).
 * A watched machine whose coordinator waits on the person says so (#1901; incubating flag
 * `coordinator`, read by `src/main/fleet.ts` only where `hello.methods` lists the threads); its
 * one control is Focus, through the same `connect` path, since deciding is a write.
 */
import { useCallback, useEffect, useMemo, useRef, useState, type JSX } from "react";
import type {
  DaemonConnectionBridge,
  FleetBridge,
  FleetMachine,
  FleetRun,
  FleetSnapshot,
  HttpsConnectionView,
  RemoteProfileView,
  TailnetPresenceView,
} from "../../../src/daemon-connection.js";
import {
  Button,
  ConnectionIndicator,
  Menu,
  StateView,
  StatusChip,
  Text,
  Time,
  counted,
  textClass,
  type MenuItem,
} from "../ui/index.js";
import {
  coordinatorIncomplete,
  coordinatorWaitingText,
  fleetSummary,
  isStale,
  machineProfileId,
  presenceText,
  slotsLabel,
  type MachinePresence,
} from "./machine-model.js";
import { ownerText, progressText, waitText } from "../runs/board/board-model.js";
import { showAddMachine } from "../daemon-connection/intent.js";
import { MachineAgentsGroup } from "./machine-agents.js";
import { useEpoch, useHostAgents, type MachineAgents } from "./use-host-agents.js";
import { MachinePools } from "./machine-pools.js";
import { usePools, type PoolsRead } from "./use-pools.js";
import { MachineResources } from "./machine-resources.js";
import { useHostResources, type HostResourcesRead } from "./use-host-resources.js";
import "./machines.css";

export interface MachinesSurfaceProps {
  /** Open a run on the focused machine. */
  onOpenRun: (runId: string) => void;
  /** Open a gate or permission ask on the focused machine. */
  onOpenInput: (inputId: string) => void;
}

export function MachinesSurface(props: MachinesSurfaceProps): JSX.Element {
  const bridge = window.orrery.daemonConnection;
  if (!bridge?.fleet)
    return (
      <div className="orrery-machines">
        <StateView kind="empty" title="Machines" body="This build shows one daemon at a time." />
      </div>
    );
  return <Machines {...props} bridge={bridge} fleet={bridge.fleet} />;
}

function useFleet(fleet: FleetBridge): FleetSnapshot {
  const [snapshot, setSnapshot] = useState(() => fleet.read());
  useEffect(() => {
    const off = fleet.subscribe(setSnapshot);
    setSnapshot(fleet.read());
    return off;
  }, [fleet]);
  return snapshot;
}

/** Tailnet presence (#1230): read by the main process only while this view is open. */
function useTailnetPresence(fleet: FleetBridge): TailnetPresenceView {
  const [presence, setPresence] = useState<TailnetPresenceView>({});
  useEffect(() => fleet.tailnetPresence?.(setPresence), [fleet]);
  return presence;
}

function Machines({
  bridge,
  fleet,
  onOpenRun,
  onOpenInput,
}: MachinesSurfaceProps & { bridge: DaemonConnectionBridge; fleet: FleetBridge }): JSX.Element {
  const snapshot = useFleet(fleet);
  const presence = useTailnetPresence(fleet);
  const pools = usePools(bridge);
  const resources = useHostResources(bridge);
  const [profiles, setProfiles] = useState<readonly RemoteProfileView[]>([]);
  const [connections, setConnections] = useState<readonly HttpsConnectionView[]>([]);
  const [problem, setProblem] = useState<string>();
  const [focusing, setFocusing] = useState<string>();

  const epoch = useEpoch(bridge);
  // Every listing takes a generation, and only the newest one listed is kept: two listings that
  // answer out of order never put the older profiles back (#1236 review). The agents read uses
  // the same listing, and gets what it listed either way, to check its reply against.
  const listing = useRef(0);
  const listProfiles = useCallback(async (): Promise<RemoteProfileView[] | undefined> => {
    if (!bridge.profiles) return undefined;
    const generation = ++listing.current;
    const now = await bridge.profiles.list().catch(() => undefined);
    if (generation === listing.current) setProfiles(now ?? []);
    return now;
  }, [bridge]);
  const loadSaved = useCallback(() => {
    void listProfiles();
    // Only where they can be watched (#1811): with the saved HTTPS connections flag on.
    if (bridge.https && fleet.watchHttps)
      void bridge.https.list().then(setConnections, () => {
        // The list keeps what it had; opening the menu asks again.
      });
  }, [bridge, fleet, listProfiles]);
  // Listed again when a machine appears, moves or changes state, and on a new connection, so a
  // profile edited elsewhere is seen with what it is now (and a report read under it dropped).
  const fleetShape = snapshot.machines.map((m) => `${m.key}\u0000${m.detail}\u0000${m.state}`).join("\n");
  useEffect(loadSaved, [loadSaved, fleetShape, epoch]);
  const { agentsFor, check } = useHostAgents(bridge, snapshot.machines, profiles, epoch, listProfiles);

  const shown = useMemo(() => new Set(snapshot.machines.map((m) => m.key)), [snapshot]);
  const unwatched = [
    ...profiles.map((profile) => ({
      id: `profile:${profile.id}`,
      label: profile.name,
      hintMachine: profile.destination,
    })),
    ...connections.map((connection) => ({
      id: `https:${connection.id}`,
      label: connection.name,
      hintMachine: new URL(connection.url).host,
    })),
  ].filter((item) => !shown.has(item.id));

  /** `key` is a machine's: `profile:<id>` or `https:<id>`. */
  const watch = useCallback(
    async (key: string, watched: boolean) => {
      const id = key.slice(key.indexOf(":") + 1);
      const result = await (key.startsWith("https:") ? fleet.watchHttps?.(id, watched) : fleet.watch(id, watched));
      if (result) setProblem(result.ok ? undefined : result.message);
    },
    [fleet],
  );
  const focus = useCallback(
    async (machine: FleetMachine) => {
      if (machine.request === undefined) return;
      setFocusing(machine.key);
      try {
        const result = await bridge.connect(machine.request);
        setProblem(result.ok ? undefined : result.message);
      } finally {
        setFocusing(undefined);
      }
    },
    [bridge],
  );

  const items: MenuItem[] = [...unwatched, { id: "\u0000new", label: "New connection profile…" }];

  return (
    <div className="orrery-machines">
      <div className="orrery-machines__summary">
        <Text style="caption" className="orrery-truncate">
          {fleetSummary(snapshot)}
        </Text>
        <Menu
          label="Watch a machine"
          items={items}
          onOpenChange={(open) => {
            if (open) loadSaved();
          }}
          onChoose={(item) => {
            if (item.id === "\u0000new") bridge.show();
            else void watch(item.id, true);
          }}
          triggerClassName={`orrery-btn orrery-btn--sm ${textClass("caption")}`}
          {...(unwatched.length === 0 ? { note: "Every saved connection is already on this screen." } : {})}
        >
          Watch a machine…
        </Menu>
        {bridge.profiles?.setUpServer && bridge.profiles.inspectServer && (
          // A new machine (#1233): the connection dialog's Add a machine, then its next steps.
          <Button size="sm" onClick={() => showAddMachine(bridge)}>
            Add a machine…
          </Button>
        )}
      </div>
      {problem !== undefined && (
        <div className={`orrery-banner ${textClass("caption")}`} role="alert">
          <Text style="caption">{problem}</Text>
        </div>
      )}
      {snapshot.machines.length === 0 ? (
        <StateView
          kind="disconnected"
          title="No daemon yet"
          body="Connect to a daemon, then watch other machines here beside it."
        />
      ) : (
        <div className="orrery-machines__body">
          {snapshot.machines.map((machine) => (
            <MachineSection
              key={machine.key}
              machine={machine}
              presence={presence[machine.key]}
              agents={agentsFor(machine)}
              onCheckAgents={() => {
                const id = machineProfileId(machine);
                if (id !== undefined) check(id);
              }}
              pools={machine.focused ? pools : undefined}
              resources={machine.focused ? resources : undefined}
              focusing={focusing === machine.key}
              busy={focusing !== undefined}
              onFocus={() => void focus(machine)}
              onUnwatch={
                machine.watched && /^(?:profile|https):/.test(machine.key)
                  ? () => void watch(machine.key, false)
                  : undefined
              }
              onOpenRun={onOpenRun}
              onOpenInput={onOpenInput}
            />
          ))}
        </div>
      )}
    </div>
  );
}

/**
 * A run's console line on its machine (#340): steps, the wait, the owner. The same words the
 * Runs board uses, read from what the machine last said; nothing when it said nothing.
 */
function consoleLine(run: FleetRun): string | undefined {
  const parts = [progressText(run), waitText(run), ownerText(run)].filter((p): p is string => p !== undefined);
  return parts.length ? parts.join(" · ") : undefined;
}

/** Rows listed per machine before "and N more": the count beside the heading is the whole of it. */
const ROWS = 8;

function MachineSection({
  machine,
  presence,
  agents,
  onCheckAgents,
  pools,
  resources,
  focusing,
  busy,
  onFocus,
  onUnwatch,
  onOpenRun,
  onOpenInput,
}: {
  machine: FleetMachine;
  presence: MachinePresence | undefined;
  /** The agents on it, when it is a managed server and the flag is on (#1236). */
  agents: MachineAgents | undefined;
  onCheckAgents: () => void;
  /** The focused machine's remote pools, when the flag is on and it sends them (#1237). */
  pools: PoolsRead | undefined;
  /** The focused machine's own resources, as its daemon observes them (#492). */
  resources: HostResourcesRead | undefined;
  focusing: boolean;
  busy: boolean;
  onFocus: () => void;
  onUnwatch: (() => void) | undefined;
  onOpenRun: (runId: string) => void;
  onOpenInput: (inputId: string) => void;
}): JSX.Element {
  const work = machine.work;
  const slots = slotsLabel(machine.slots);
  const stale = isStale(machine);
  const since = new Date(machine.staleSince ?? work?.asOf ?? Date.now());
  // Only the focused machine's objects can be opened: every other surface shows that one.
  const open = machine.focused;

  return (
    <section
      className={machine.focused ? "orrery-machine orrery-machine--focused" : "orrery-machine"}
      aria-label={`${machine.name}${machine.focused ? ", focused" : ""}`}
    >
      <div className="orrery-machine__head">
        <h2 className={`orrery-machine__name ${textClass("heading")} orrery-truncate`} title={machine.name}>
          {machine.name}
        </h2>
        <Text style="caption" className="orrery-machine__detail orrery-truncate">
          {machine.detail}
        </Text>
        <ConnectionIndicator state={machine.state} since={since} className="orrery-machine__state" />
        {machine.focused ? (
          <Text style="eyebrow" className="orrery-machine__focus">
            Focused
          </Text>
        ) : (
          <div className="orrery-machine__actions">
            {machine.request !== undefined && (
              <Button
                size="sm"
                onClick={onFocus}
                disabled={busy}
                {...(busy
                  ? { disabledReason: focusing ? "Focusing this machine" : "Another machine is focusing" }
                  : {})}
              >
                {focusing ? "Focusing…" : "Focus"}
              </Button>
            )}
            {onUnwatch && (
              <Button size="sm" tone="ghost" onClick={onUnwatch}>
                Stop watching
              </Button>
            )}
          </div>
        )}
      </div>

      {(slots !== undefined || work) && (
        <div className="orrery-machine__facts">
          {work && <Text style="caption">{counted(work.activeTotal, "active run")}</Text>}
          {slots !== undefined && <Text style="caption">{slots}</Text>}
        </div>
      )}
      {presence !== undefined && (
        <Text style="caption" as="p" className="orrery-machine__presence">
          {presenceText(presence)}
          {presence.kind === "offline" && presence.lastSeen !== undefined && (
            <>
              {" · last seen "}
              <Time at={new Date(presence.lastSeen)} show="relative" />
            </>
          )}
        </Text>
      )}
      {/* Beside the connection's own reason, never in place of it: that may be a refusal to sign
          in or a different machine, which the tailnet knows nothing about. */}
      {machine.reason !== undefined && (
        <Text style="caption" as="p" className="orrery-machine__reason">
          {machine.reason}
        </Text>
      )}
      {stale && work && (
        <div className={`orrery-banner ${textClass("caption")} orrery-banner--stale`} role="status">
          <Text style="caption">
            Last heard <Time at={new Date(machine.staleSince!)} show="relative" /> — this is what it said then.
          </Text>
        </div>
      )}

      {!work ? (
        <Text style="caption" as="p" className="orrery-machine__unread">
          Not read yet. Its work shows here once it answers.
        </Text>
      ) : (
        <>
          <Waits machine={machine} open={open} onOpenInput={onOpenInput} />
          {!open && (
            <CoordinatorWaiting
              machine={machine}
              focusing={focusing}
              busy={busy}
              onFocus={machine.request !== undefined ? onFocus : undefined}
            />
          )}
          <Runs machine={machine} open={open} onOpenRun={onOpenRun} />
          {!open && (work.inputs.length > 0 || work.runs.length > 0) && (
            <Text style="caption" as="p" className="orrery-machine__hint">
              Read-only. Focus this machine to answer or open its runs.
            </Text>
          )}
        </>
      )}
      {agents !== undefined && (
        <MachineAgentsGroup machineName={machine.name} agents={agents} onCheck={onCheckAgents} />
      )}
      {resources !== undefined && <MachineResources resources={resources} />}
      {pools !== undefined && <MachinePools pools={pools} />}
    </section>
  );
}

function Waits({
  machine,
  open,
  onOpenInput,
}: {
  machine: FleetMachine;
  open: boolean;
  onOpenInput: (inputId: string) => void;
}): JSX.Element | null {
  const inputs = machine.work?.inputs ?? [];
  if (inputs.length === 0) return null;
  const more = inputs.length - ROWS;
  return (
    <div className="orrery-machine__group">
      <Text style="eyebrow" as="h3" className="orrery-machine__group-head">
        {counted(machine.work!.waiting, "ask")} waiting
      </Text>
      <ul className="orrery-machine__list">
        {inputs.slice(0, ROWS).map((input) => (
          <li key={input.id} className="orrery-machine__row">
            <StatusChip status="waiting" label={input.tier === "permission" ? "permission" : "gate"} aligned />
            {open ? (
              <button
                type="button"
                className={`orrery-machine__link ${textClass("body")} orrery-truncate`}
                title={`${input.runName}: ${input.question}`}
                onClick={() => onOpenInput(input.id)}
              >
                {input.runName}
              </button>
            ) : (
              <Text style="body" className="orrery-truncate" title={`${input.runName}: ${input.question}`}>
                {input.runName}
              </Text>
            )}
            <Text style="caption" className="orrery-machine__question orrery-truncate" title={input.question}>
              {input.question}
            </Text>
          </li>
        ))}
      </ul>
      {more > 0 && <Text style="caption">and {counted(more, "more ask")}</Text>}
    </div>
  );
}

/**
 * A coordinator waiting on the person on a watched machine (#1901). Read-only, like every other
 * row here: what waits is decided in the coordinator panel once the machine is focused, so the
 * one control is Focus, through the same connection path as the head's.
 */
function CoordinatorWaiting({
  machine,
  focusing,
  busy,
  onFocus,
}: {
  machine: FleetMachine;
  focusing: boolean;
  busy: boolean;
  onFocus: (() => void) | undefined;
}): JSX.Element | null {
  const coordinator = machine.work?.coordinator;
  const words = coordinatorWaitingText(coordinator);
  if (words === undefined) return null;
  // A partial read with nothing found so far says so, with Focus to check in the panel: the
  // queue is not known to be clear, and nothing is known to wait either.
  const incomplete = coordinatorIncomplete(coordinator);
  const verb = incomplete ? "check" : "decide";
  return (
    <div
      className="orrery-machine__group"
      {...(incomplete ? { "data-coordinator-incomplete": "" } : { "data-coordinator-waiting": "" })}
    >
      <Text style="eyebrow" as="h3" className="orrery-machine__group-head">
        {incomplete ? "Coordinator not fully checked" : "Coordinator waiting"}
      </Text>
      <div className="orrery-machine__coordinator">
        <StatusChip status={incomplete ? "stale" : "waiting"} label="coordinator" aligned />
        <Text style="body" className="orrery-truncate">
          {words}
        </Text>
        {onFocus !== undefined && (
          <Button
            size="sm"
            onClick={onFocus}
            disabled={busy}
            aria-label={`Focus ${machine.name} to ${verb}`}
            {...(busy ? { disabledReason: focusing ? "Focusing this machine" : "Another machine is focusing" } : {})}
          >
            {focusing ? "Focusing…" : `Focus to ${verb}`}
          </Button>
        )}
      </div>
    </div>
  );
}

function Runs({
  machine,
  open,
  onOpenRun,
}: {
  machine: FleetMachine;
  open: boolean;
  onOpenRun: (runId: string) => void;
}): JSX.Element | null {
  const work = machine.work!;
  if (work.runs.length === 0)
    return (
      <Text style="caption" as="p" className="orrery-machine__idle">
        No active runs.
      </Text>
    );
  const more = work.activeTotal - Math.min(ROWS, work.runs.length);
  return (
    <div className="orrery-machine__group">
      <Text style="eyebrow" as="h3" className="orrery-machine__group-head">
        Active runs
      </Text>
      <ul className="orrery-machine__list">
        {work.runs.slice(0, ROWS).map((run) => {
          const line = consoleLine(run);
          return (
            <li key={run.id} className="orrery-machine__row">
              <StatusChip status={run.status} aligned />
              {open ? (
                <button
                  type="button"
                  className={`orrery-machine__link ${textClass("body")} orrery-truncate`}
                  title={run.name}
                  onClick={() => onOpenRun(run.id)}
                >
                  {run.name}
                </button>
              ) : (
                <Text style="body" className="orrery-truncate" title={run.name}>
                  {run.name}
                </Text>
              )}
              {(line || run.operations?.lastActivityAt) && (
                <Text style="caption" className="orrery-machine__console orrery-truncate" title={line}>
                  {line}
                  {line && run.operations?.lastActivityAt ? " · " : ""}
                  {run.operations?.lastActivityAt && (
                    <Time at={new Date(run.operations.lastActivityAt)} show="relative" />
                  )}
                </Text>
              )}
            </li>
          );
        })}
      </ul>
      {more > 0 && <Text style="caption">and {counted(more, "more run")}</Text>}
    </div>
  );
}
