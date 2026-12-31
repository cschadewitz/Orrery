// A snapshot of a machine whose CPU and memory its system reported (Windows and macOS, #1819): what its
// schema takes, and what a client is sent of it by the protocol it reads in.
import { HostResourceSnapshotSchema, hostResourceFixture, hostResourcesForReader } from "@orrery/protocol";

const METRICS = {
  "a busy processor": { cpu: { value: { utilizationRatio: 1, intervalMs: 5_000, logicalCores: 8 } } },
  "little memory": { memory: { value: { totalBytes: 100, availableBytes: 1, freeBytes: null } } },
  "more free than there is": { memory: { value: { totalBytes: 100, availableBytes: 50, freeBytes: 101 } } },
  "more available than there is": { memory: { value: { totalBytes: 100, availableBytes: 101, freeBytes: null } } },
  "no word of free memory": { memory: { value: { totalBytes: 100, availableBytes: 50 } } },
  "free memory in words": { memory: { value: { totalBytes: 100, availableBytes: 50, freeBytes: "null" } } },
  "another source": { cpu: { source: "node-os-load" } },
};
/** The fixture `kind`, with these fields of its metrics changed. */
function snapshot({ kind, changed }) {
  const whole = hostResourceFixture(kind);
  for (const [name, fields] of Object.entries(METRICS[changed] ?? {})) Object.assign(whole[name], fields);
  return whole;
}
const unread = (source, reason) => ({ status: "unavailable", source, reason });

export default {
  schema: {
    run(input) {
      const { success, error } = HostResourceSnapshotSchema.safeParse(input);
      return success ? null : error.issues.map(({ path, message }) => [path, message]);
    },
    *cases() {
      for (const kind of ["windows", "macos"])
        for (const changed of ["as it is", ...Object.keys(METRICS)])
          yield { name: `${kind}, ${changed}`, input: snapshot({ kind, changed }) };
    },
  },
  reader: {
    // Null when it is sent as it is.
    run({ snapshot, reader }) {
      const own = hostResourcesForReader(snapshot, reader ?? undefined);
      return own === snapshot ? null : own;
    },
    *cases() {
      const machines = {
        windows: hostResourceFixture("windows"),
        macos: hostResourceFixture("macos"),
        "busy windows": snapshot({ kind: "windows", changed: "a busy processor" }),
        "full windows": snapshot({ kind: "windows", changed: "little memory" }),
        "windows at its start": { ...hostResourceFixture("windows"), cpu: unread("node-os-cpus", "warming-up") },
        "windows without memory": { ...hostResourceFixture("windows"), memory: unread("node-os-memory", "timeout") },
        "a linux machine": hostResourceFixture("pressure"),
        "linux memory beside a windows processor": {
          ...hostResourceFixture("windows"),
          memory: hostResourceFixture().memory,
        },
      };
      const more = [
        [1, 200],
        [2, 0],
        [2, 201],
        [3, 0],
      ];
      for (const [name, snapshot] of Object.entries(machines))
        for (const version of [null, [2, 199], [2, 200], ...(name === "macos" ? more : [])]) {
          const reader = version && { major: version[0], minor: version[1] };
          yield { name: `${name}, for ${version?.join(".") ?? "nobody"}`, input: { snapshot, reader } };
        }
    },
  },
};
