/**
 * Reading the agents on each managed server the Machines surface shows (#1236).
 *
 * - **The Agents dialog's read, nothing new.** `profiles.hostAgents`: main runs the server
 *   program's `status` over the profile's pinned-only connection, as one agent action on that
 *   machine. It is absent unless the `tailnet-hosts` flag is on, and then nothing is read.
 * - **Only while the surface is open, and only on an event.** Each managed server that is
 *   connected is read once per connection epoch and profile binding, while this hook is mounted,
 *   and again when the person asks (**Check again**). There is no timer: the surface already
 *   reads tailnet presence only while it is open (#1230), and this adds no polling.
 * - **One read per machine in this window.** Through Config's queue (`queued`), so a Config read
 *   and this one wait for each other instead of one being refused.
 * - **Only the newest read of a profile lands.** Each read takes a generation; a reply, or the
 *   profile list taken for it, from an older generation is dropped before it touches any state,
 *   so two reads that return out of order never leave the older one on screen.
 * - **A reply is checked when it arrives.** The profiles are listed again, and the reply is kept
 *   only if the epoch is the one it was asked under and the profile still has the binding it was
 *   asked with; otherwise it is dropped, and the new binding is read in its turn.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DaemonConnectionBridge, FleetMachine, RemoteProfileView } from "../../../src/daemon-connection.js";
import { queued } from "../config/server-report.js";
import { machineProfileId } from "./machine-model.js";
import { managedServer, profileBinding, reportBelongs, type AgentReport } from "./host-agent-model.js";

/** What the surface shows about one managed server's agents. */
export interface MachineAgents {
  profile: RemoteProfileView;
  /** The report, only while it belongs to this epoch and the profile's binding. */
  report?: AgentReport;
  reading: boolean;
  /** A read can start now: the machine is connected. */
  readable: boolean;
}

/** The connection epoch this window is on, followed as it changes. */
export function useEpoch(bridge: DaemonConnectionBridge): number {
  const [epoch, setEpoch] = useState(() => bridge.read().epoch);
  useEffect(() => {
    const off = bridge.subscribe((snapshot) => setEpoch(snapshot.epoch));
    setEpoch(bridge.read().epoch);
    return off;
  }, [bridge]);
  return epoch;
}

export function useHostAgents(
  bridge: DaemonConnectionBridge,
  machines: readonly FleetMachine[],
  profiles: readonly RemoteProfileView[],
  epoch: number,
  /** Lists the profiles again, keeping the list only if no newer listing started; returns it. */
  listProfiles: () => Promise<RemoteProfileView[] | undefined>,
): { agentsFor: (machine: FleetMachine) => MachineAgents | undefined; check: (profileId: string) => void } {
  const read = bridge.profiles?.hostAgents;
  const [reports, setReports] = useState<Record<string, AgentReport>>({});
  const [reading, setReading] = useState<Record<string, true>>({});
  const live = useRef(true);
  const asked = useRef(new Set<string>());
  const latest = useRef(new Map<string, number>());
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);

  /** The managed servers on screen that are connected, with the binding each would be read under. */
  const targets = useMemo(() => {
    if (!read) return [];
    return machines.flatMap((machine) => {
      const id = machineProfileId(machine);
      const profile = id === undefined ? undefined : profiles.find((p) => p.id === id);
      return profile && managedServer(profile) && machine.state === "live"
        ? [{ id: profile.id, binding: profileBinding(profile) }]
        : [];
    });
  }, [read, machines, profiles]);

  const start = useCallback(
    (id: string, binding: string, at: number) => {
      if (!read) return;
      const token = (latest.current.get(id) ?? 0) + 1;
      latest.current.set(id, token);
      setReading((now) => ({ ...now, [id]: true }));
      void queued(id, () => read(id))
        .catch(() => ({ ok: false as const, message: "The app could not ask that machine." }))
        .then(async (result) => {
          // Checked at the moment it would be shown: the epoch, and the profile as it is now.
          const now = await listProfiles();
          // Only the newest read of this profile writes anything: an older one that answers (or
          // lists the profiles) after it would otherwise put back what it saw.
          if (!live.current || latest.current.get(id) !== token) return;
          setReading((was) => {
            const { [id]: _done, ...rest } = was;
            return rest;
          });
          if (!now) return;
          const profile = now.find((p) => p.id === id);
          const report: AgentReport = { profileId: id, epoch: at, binding, at: new Date().toISOString(), result };
          if (bridge.read().epoch !== at || !reportBelongs(report, at, profile)) return;
          setReports((was) => ({ ...was, [id]: report }));
        });
    },
    [bridge, read, listProfiles],
  );

  useEffect(() => {
    for (const { id, binding } of targets) {
      const key = JSON.stringify([id, binding, epoch]);
      if (asked.current.has(key)) continue;
      asked.current.add(key);
      start(id, binding, epoch);
    }
  }, [targets, epoch, start]);

  const check = useCallback(
    (profileId: string) => {
      const target = targets.find((t) => t.id === profileId);
      if (target) start(target.id, target.binding, epoch);
    },
    [targets, epoch, start],
  );

  const agentsFor = useCallback(
    (machine: FleetMachine): MachineAgents | undefined => {
      if (!read) return undefined;
      const id = machineProfileId(machine);
      const profile = id === undefined ? undefined : profiles.find((p) => p.id === id);
      if (!profile || !managedServer(profile)) return undefined;
      const report = reports[profile.id];
      return {
        profile,
        ...(reportBelongs(report, epoch, profile) ? { report: report! } : {}),
        reading: reading[profile.id] === true,
        readable: machine.state === "live",
      };
    },
    [read, profiles, reports, reading, epoch],
  );

  return { agentsFor, check };
}
