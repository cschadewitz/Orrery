/** Whether anything is left in a process group, as a signal-0 probe of it finds. */

/** What a signal-0 probe of a process group finds: `gone` only on ESRCH. */
export type ProcessGroupProbe = (pgid: number) => "alive" | "gone" | "unknown";

export const probeProcessGroup: ProcessGroupProbe = (pgid) => {
  // No process groups there: the probe's ESRCH would say nothing about what Claude started (#1803).
  if (process.platform === "win32") return "unknown";
  try {
    process.kill(-pgid, 0);
    return "alive";
  } catch (error) {
    // EPERM (a member Orrery may not signal) or anything else proves nothing.
    return (error as NodeJS.ErrnoException).code === "ESRCH" ? "gone" : "unknown";
  }
};
