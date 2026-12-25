/**
 * The focused machine's resource snapshot as rows of words for the Machines surface (#492).
 *
 * One line per reading: what it is, then what the daemon observed. Every metric the daemon did
 * not observe says "Unknown" and why, never a zero. Numbers, units, warning sentences and
 * reason sentences are `resources/resource-model.ts`'s, so this surface and the fixture preview
 * say the same thing about the same reading.
 */
import type { HostResourceSnapshot, ResourceMetric, STORAGE_ROLES, WorkstreamSummary } from "@orrery/protocol";

type StorageRole = (typeof STORAGE_ROLES)[number];
import { counted } from "../ui/index.js";
import { bytes, percent, RESOURCE_REASONS, seconds, supportedMetric } from "../resources/resource-model.js";

export interface ResourceLine {
  key: string;
  label: string;
  text: string;
  /** False when the daemon has no current value: the row reads as unknown or last known. */
  observed: boolean;
}

export const RESOURCE_NOTE =
  "Advisory. The daemon's whole machine, including load that is not Orrery's. Readings change before a launch and reserve nothing.";

export const RESOURCES_OFF =
  "Not offered to this connection. The daemon needs Orrery 0.9 or later, and the app's credential needs the host.telemetry.read grant.";

function line<T>(key: string, label: string, metric: ResourceMetric<T>, words: (value: T) => string): ResourceLine {
  if (!("value" in metric)) return { key, label, text: `Unknown. ${RESOURCE_REASONS[metric.reason]}`, observed: false };
  const stale = metric.status === "stale" ? ` Stale: ${RESOURCE_REASONS[metric.reason]}` : "";
  return { key, label, text: `${words(metric.value)}${stale}`, observed: metric.status === "available" };
}

const ROLE_LABEL: Record<StorageRole, string> = {
  store: "Store disk",
  workspace: "Workspace disk",
  temp: "Temp space",
};

function workstreamText(summary: WorkstreamSummary): ResourceLine {
  if (!("value" in summary))
    return {
      key: "workstreams",
      label: "Orrery work",
      text:
        summary.status === "permission-denied"
          ? "Not shown to this connection."
          : summary.reason === "scope-unverified"
            ? "Not counted by this daemon yet."
            : `Unknown. ${RESOURCE_REASONS[summary.reason]}`,
      observed: false,
    };
  return line("workstreams", "Orrery work", summary, (v) =>
    [
      counted(v.activeRoots, "active workstream"),
      `${v.executingRuns} executing, ${v.waitingRuns} waiting, ${v.blockedRuns} blocked, ${v.uncertainRuns} uncertain`,
      v.complete ? "runs this connection can see" : "partial count of the runs this connection can see",
    ].join(" · "),
  );
}

export function resourceLines(snapshot: HostResourceSnapshot): ResourceLine[] {
  const lines: ResourceLine[] = [
    line("cpu", "CPU", supportedMetric(snapshot, "cpu", snapshot.cpu), (v) =>
      [`${percent(v.utilizationRatio)} busy`, `over ${seconds(v.intervalMs)}`, counted(v.logicalCores, "core")].join(
        " · ",
      ),
    ),
    line("memory", "Memory", supportedMetric(snapshot, "memory", snapshot.memory), (v) =>
      [
        `${bytes(v.availableBytes)} available of ${bytes(v.totalBytes)}`,
        // Windows says what is available, not what is free (#1819).
        ...(v.freeBytes === null ? [] : [`${bytes(v.freeBytes)} free`]),
      ].join(" · "),
    ),
  ];
  // A limit is worth a row only when one is visible: "no finite limit" on every laptop is noise.
  const limit = supportedMetric(snapshot, "memoryLimit", snapshot.memoryLimit);
  if (!("value" in limit) || limit.value.headroomBytes !== null)
    lines.push(
      line("memoryLimit", "Memory limit", limit, (v) =>
        v.headroomBytes === null
          ? "No finite visible limit"
          : `${bytes(v.headroomBytes)} headroom under the cgroup limit`,
      ),
    );
  const swap = supportedMetric(snapshot, "swap", snapshot.swap);
  const activity = supportedMetric(snapshot, "swapActivity", snapshot.swapActivity);
  lines.push(
    line("swap", "Swap", swap, (v) => {
      const used = `${bytes(v.usedBytes)} used of ${bytes(v.totalBytes)}`;
      if (!("value" in activity)) return `${used} · activity unknown`;
      const { inBytesPerSecond: rin, outBytesPerSecond: rout } = activity.value;
      return rin === 0 && rout === 0
        ? `${used} · no swapping in the last interval`
        : `${used} · ${bytes(rin)}/s in, ${bytes(rout)}/s out`;
    }),
  );
  for (const disk of snapshot.storage)
    lines.push(
      line(disk.role, ROLE_LABEL[disk.role], supportedMetric(snapshot, "storage", disk.measurement), (v) =>
        [
          `${bytes(v.availableBytes)} available of ${bytes(v.totalBytes)}`,
          ...(v.capacityRelation === "shared-memory" ? ["in memory, shares RAM"] : []),
        ].join(" · "),
      ),
    );
  lines.push(workstreamText(snapshot.workstreams));
  return lines;
}
