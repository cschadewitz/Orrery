/** Main-owned guided submission/recovery over the existing encrypted intent journal. */
import { AdmissionRetryResultSchema, RequestsSubmitResultSchema, RunsAdmitResultSchema } from "@orrery/protocol";
import type { EditorTarget, LaunchResponse, LaunchReview, RetainedLaunch } from "../configuration-launch-contract.js";
import {
  AdmissionIntents,
  isProtectedStorageRefusal,
  type IntentRecord,
  type IntentScope,
} from "./admission-intents.js";
import { parseGuidedReview } from "./guided-intent-contract.js";
import { finalRefusal } from "../launch-refusal.js";
import { notSent } from "./launch-not-sent.js";
import { WorkflowLaunchFence } from "./workflow-launch-fence.js";

export interface GuidedIntentConnection {
  readonly scope: IntentScope;
  readonly target: EditorTarget;
  assertCurrent(): void;
  /** Must independently verify authoritative review/checkout; caller-provided evidence is insufficient. */
  verifyReview(review: LaunchReview): Promise<void>;
  /** Explicit original-target recovery review, using current authority; never recapture new guards. */
  verifyRecovery(record: IntentRecord): Promise<void>;
  send(record: IntentRecord): Promise<LaunchResponse>;
  /**
   * Whether the daemon confirms, now, that a retained launch's work has ended (#1019): its admission resolved to an
   * accepted run and that run is in a terminal state. Anything it cannot prove is `false`. It never sends, retries or
   * reconciles the launch. A palette start (#2595) recorded no operation, so its key is fenced instead: one that
   * admitted nothing can then never admit a run, and is ended too.
   */
  settled(record: IntentRecord): Promise<boolean>;
  recover(record: IntentRecord, action: "inspect" | "reconcile"): Promise<LaunchResponse>;
}
function sameTarget(a: EditorTarget, b: EditorTarget): boolean {
  return a.workspaceId === b.workspaceId && a.instanceId === b.instanceId && a.epoch === b.epoch;
}
function response(raw: LaunchResponse, mode: "direct" | "request"): LaunchResponse {
  if (raw.kind === "direct" && mode === "direct") {
    RunsAdmitResultSchema.parse(raw.receipt);
    return raw;
  }
  if (raw.kind === "request" && mode === "request")
    return { kind: "request", receipt: RequestsSubmitResultSchema.parse(raw.receipt) };
  if (raw.kind !== "retry") throw new Error("Admission receipt has the wrong retained operation kind.");
  const receipt = AdmissionRetryResultSchema.parse(raw.receipt);
  if (receipt.state === "resolved") {
    if (mode === "direct") {
      // Nested core direct receipts do not include operationId; the envelope supplies it.
      RunsAdmitResultSchema.parse({ ...Object(receipt.result), operationId: receipt.operationId });
    } else RequestsSubmitResultSchema.parse(receipt.result);
  }
  return { kind: "retry", receipt };
}
/** Whether the daemon recorded for good that this launch's run is never created (#2682). */
const refusedForGood = (raw: LaunchResponse): boolean =>
  finalRefusal(
    raw.kind !== "retry" ? raw.receipt : raw.receipt.state === "resolved" ? raw.receipt.result : undefined,
  ) !== undefined;
/** After a send, a storage refusal must not say "no run was submitted": recovery is the next step. */
async function afterSend<T>(work: () => Promise<T>): Promise<T> {
  try {
    return await work();
  } catch (error) {
    if (isProtectedStorageRefusal(error)) throw error.at("after-send");
    throw error;
  }
}
export class GuidedLaunchController {
  private generation = 0;
  /** How many recoveries of each intent are in flight; an abandon waits for none of them to be. */
  private readonly recovering = new Map<string, number>();
  /** Intents whose confirmed abandon is waiting for the journal. */
  private readonly abandoning = new Set<string>();
  /** Retained launches whose end is being confirmed with the daemon (#1019). */
  private readonly settling = new Set<string>();
  private readonly pending = new Map<string, Promise<{ intent: RetainedLaunch; response: LaunchResponse }>>();
  constructor(
    private readonly journal: AdmissionIntents,
    private readonly connect: () => Promise<GuidedIntentConnection>,
    /** Shared with the palette's starts and with workflow rename and delete (#1378). */
    private readonly fence: WorkflowLaunchFence = new WorkflowLaunchFence(),
  ) {}
  async submit(raw: LaunchReview): Promise<{ intent: RetainedLaunch; response: LaunchResponse }> {
    const generation = this.generation;
    const review = parseGuidedReview(raw);
    // Counted before the first await, so a rename or delete of the workflow excludes it (#1378).
    return this.fence.launch(review.workflowId, () => this.submitReviewed(generation, review));
  }
  private async submitReviewed(
    generation: number,
    review: LaunchReview,
  ): Promise<{ intent: RetainedLaunch; response: LaunchResponse }> {
    const { connection, record, fence } = await this.retain(generation, review);
    fence();
    const existing = this.pending.get(record.id);
    if (existing) return existing;
    const work = this.send(connection, record);
    this.pending.set(record.id, work);
    try {
      return await work;
    } finally {
      if (this.pending.get(record.id) === work) this.pending.delete(record.id);
    }
  }
  /**
   * Everything before the send. A refusal here is certain to have retained and sent nothing, and says so (#2595);
   * a storage refusal says it itself, because only it knows whether the journal could be read.
   */
  private async retain(
    generation: number,
    review: LaunchReview,
  ): Promise<{ connection: GuidedIntentConnection; record: IntentRecord; fence: () => void }> {
    try {
      const connection = await this.connect();
      connection.assertCurrent();
      if (!sameTarget(review.target, connection.target))
        throw new Error("The reviewed target changed. Review the original target before submitting.");
      await connection.verifyReview(review);
      connection.assertCurrent();
      // The journal calls await, so an abandon can be confirmed meanwhile. It bumps the generation
      // before its own journal write, so this fence (in the journal's queue, then again here,
      // before `pending` is set) stops this submit from sending an intent being abandoned, or
      // from retaining a new one in its place. The abandon in turn refuses once `pending` is set.
      // The connection is checked there too: nothing is written for one that changed meanwhile.
      // The only generation movement allowed is this attempt's own release (#1019).
      let expected = generation;
      const fence = () => {
        if (expected !== this.generation) throw new Error("The retained intent changed while review was pending.");
        connection.assertCurrent();
      };
      fence();
      if (await this.releaseSettled(connection, review, fence)) expected += 1;
      fence();
      return { connection, record: await this.journal.retainGuided(connection.scope, review, fence), fence };
    } catch (error) {
      throw isProtectedStorageRefusal(error) ? error : notSent(error);
    }
  }
  private async send(
    connection: GuidedIntentConnection,
    record: IntentRecord,
  ): Promise<{ intent: RetainedLaunch; response: LaunchResponse }> {
    connection.assertCurrent();
    const result = response(await connection.send(record), record.guided!.review.command.mode);
    connection.assertCurrent();
    return afterSend(async () => {
      await this.retainReceipt(connection, record, result);
      const intent = (await this.journal.guidedList(connection.scope)).find((r) => r.intentId === record.id)!;
      if (refusedForGood(result)) await this.releaseRefused(connection, record.id);
      return { intent, response: result };
    });
  }
  /**
   * A retained launch of the same workflow stands in the way of new work only while its work may still be created
   * or running (#1019). Once the daemon confirms its run is terminal it is released, so a relaunch is new work and
   * needs no abandon. A launch that is pending here, being recovered, or not proven ended is kept, and the launch
   * is refused as before. True when this call released one.
   */
  private async releaseSettled(
    connection: GuidedIntentConnection,
    review: LaunchReview,
    fence: () => void,
  ): Promise<boolean> {
    const held = await this.journal.heldOther(connection.scope, review);
    fence();
    if (
      !held ||
      this.pending.has(held.id) ||
      this.journal.starting.has(held.id) ||
      this.recovering.has(held.id) ||
      this.settling.has(held.id) ||
      this.abandoning.has(held.id)
    )
      return false;
    const generation = this.generation;
    // Marked while the daemon is read, so it cannot be abandoned or released twice meanwhile.
    this.settling.add(held.id);
    try {
      if (!(await connection.settled(held))) return false;
      fence();
      // Checked in the journal's queue too, and again just before the history and journal are written.
      const current = () => {
        fence();
        if (
          generation !== this.generation ||
          this.pending.has(held.id) ||
          this.journal.starting.has(held.id) ||
          this.recovering.has(held.id)
        )
          throw new Error("The retained intent changed while review was pending.");
      };
      current();
      await this.journal.settle(connection.scope, held, current);
      this.generation += 1;
      return true;
    } finally {
      this.settling.delete(held.id);
    }
  }
  /**
   * A launch the daemon refused for good leaves nothing to recover, so it is not kept: kept, it would hold the
   * workflow against every later launch. Best effort: one that could not be released is released by the next launch.
   */
  private async releaseRefused(connection: GuidedIntentConnection, id: string): Promise<void> {
    try {
      const record = await this.journal.guided(connection.scope, id);
      await this.journal.settle(connection.scope, record, () => connection.assertCurrent());
    } catch {
      // Still retained, and still refused for good whenever it is asked about.
    }
  }
  async retained(): Promise<readonly RetainedLaunch[]> {
    const connection = await this.connect();
    connection.assertCurrent();
    return await this.journal.guidedList(connection.scope);
  }
  async recover(id: string, action: "inspect" | "reconcile"): Promise<LaunchResponse> {
    const connection = await this.connect();
    connection.assertCurrent();
    if (this.abandoning.has(id)) throw new Error("The retained intent is being abandoned.");
    // Its end is being confirmed for a release (#1019): recovering it meanwhile could race the release.
    if (this.settling.has(id))
      throw new Error("The retained intent is being checked for release. Recover it again in a moment.");
    // Held before the journal lookup awaits, so an abandon confirmed meanwhile sees it and refuses.
    this.recovering.set(id, (this.recovering.get(id) ?? 0) + 1);
    try {
      const record = await this.journal.guided(connection.scope, id);
      connection.assertCurrent();
      await connection.verifyRecovery(record);
      connection.assertCurrent();
      await this.journal.guided(connection.scope, id);
      connection.assertCurrent();
      const result = response(await connection.recover(record, action), record.guided!.review.command.mode);
      connection.assertCurrent();
      await afterSend(() => this.retainReceipt(connection, record, result));
      if (refusedForGood(result)) await this.releaseRefused(connection, id);
      return result;
    } finally {
      const left = (this.recovering.get(id) ?? 1) - 1;
      if (left > 0) this.recovering.set(id, left);
      else this.recovering.delete(id);
    }
  }
  async abandon(id: string, confirm: () => Promise<boolean>): Promise<{ abandoned: boolean }> {
    if (this.pending.has(id) || this.recovering.has(id) || this.settling.has(id))
      throw new Error("Inspect the pending original intent before abandoning it.");
    const connection = await this.connect();
    connection.assertCurrent();
    await this.journal.guided(connection.scope, id);
    if (!(await confirm())) return { abandoned: false };
    connection.assertCurrent();
    const current = await this.connect();
    current.assertCurrent();
    connection.assertCurrent();
    if (
      current.scope.target !== connection.scope.target ||
      current.scope.principalId !== connection.scope.principalId ||
      current.scope.workspaceId !== connection.scope.workspaceId
    )
      throw new Error("Authenticated intent scope changed during confirmation.");
    if (this.pending.has(id) || this.recovering.has(id) || this.settling.has(id))
      throw new Error("The original intent is pending; inspect it first.");
    // From here no submit may send this intent and no recovery may start on it: the generation
    // fences submits still waiting for the journal, `abandoning` refuses new recoveries, and the
    // journal write is queued behind every lookup already waiting.
    this.generation += 1;
    this.abandoning.add(id);
    try {
      await this.journal.abandon(connection.scope, id);
    } finally {
      this.abandoning.delete(id);
    }
    return { abandoned: true };
  }
  private async retainReceipt(
    connection: GuidedIntentConnection,
    record: IntentRecord,
    result: LaunchResponse,
  ): Promise<void> {
    let operationId: string | undefined, admissionId: string | undefined;
    if (result.kind === "retry") {
      operationId = result.receipt.operationId;
      if (result.receipt.state === "resolved")
        admissionId = (result.receipt.result as { admissionId: string }).admissionId;
    } else {
      admissionId = result.receipt.admissionId;
      if (result.kind === "direct") operationId = result.receipt.operationId;
    }
    await this.journal.recordGuidedReceipt(connection.scope, record.id, {
      ...(operationId ? { operationId } : {}),
      ...(admissionId ? { admissionId } : {}),
    });
  }
}
