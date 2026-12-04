/**
 * The one fence between this desktop's launches of a workflow and a rename or delete of it
 * (#1378). Both launch paths that retain an intent take part: Launch work's guided submit
 * (`guided-launch.ts`) and the palette's Start or recover a run (`AdmissionIntentController`).
 * A launch is counted from its first line to its last; a rename or delete marks the workflow
 * for as long as its final check and its change take. Each side checks and sets before its
 * first await, so they exclude each other. Keyed by workflow id alone: a launch of the same id
 * for another workspace on this desktop waits too, which costs a retry and strands nothing.
 */
export class WorkflowLaunchFence {
  private readonly launching = new Map<string, number>();
  private readonly changing = new Set<string>();

  /** Run a launch of `workflowId`, refused while it is being renamed or deleted here. */
  launch<T>(workflowId: string, work: () => Promise<T>): Promise<T> {
    if (this.changing.has(workflowId))
      return Promise.reject(
        new Error("This workflow is being renamed or deleted on this computer. Launch it again after that."),
      );
    this.launching.set(workflowId, (this.launching.get(workflowId) ?? 0) + 1);
    return work().finally(() => {
      const left = (this.launching.get(workflowId) ?? 1) - 1;
      if (left > 0) this.launching.set(workflowId, left);
      else this.launching.delete(workflowId);
    });
  }

  /** Run a rename or delete of `workflowId`, refused while a launch of it is in flight here. */
  change<T>(workflowId: string, work: () => Promise<T>): Promise<T> {
    if (this.launching.has(workflowId))
      return Promise.reject(
        new Error("A launch of this workflow is being submitted on this computer. Review again once it is sent."),
      );
    if (this.changing.has(workflowId))
      return Promise.reject(new Error("This workflow is already being renamed or deleted."));
    this.changing.add(workflowId);
    return work().finally(() => this.changing.delete(workflowId));
  }
}
