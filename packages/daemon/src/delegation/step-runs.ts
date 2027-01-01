/**
 * Which remote run each attempt of a delegated step followed (#2543, incubating flag `remote-files`):
 * what a file of that attempt is looked for in.
 *
 * A delegation's receipt (`receipts.ts`) says which run it is at now, and a retried step may have
 * started another one since. So every attempt gets a record of its own when it starts to follow a
 * run, beside the receipts in `steps/`, where an older Orrery does not look. It is written once:
 * the same again changes nothing, and another run for the same attempt is refused. It never decides
 * what is sent to run: a record that could not be written costs only the files' view.
 *
 * An attempt from before there were records is found by its receipt, when that has only ever been at
 * one run. When it has been at more, nothing says which one the attempt followed, and none is named.
 */
import { createHash, randomUUID } from "node:crypto";
import { closeSync, fsyncSync, mkdirSync, openSync, readFileSync, renameSync, rmSync, writeSync } from "node:fs";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { z } from "zod";
import { DelegationReceipts } from "./receipts.js";

const StepRunSchema = z.object({
  version: z.literal(1),
  parentRunId: z.string().min(1),
  stepRunId: z.string().min(1),
  /** The remote's id in this daemon's configuration. */
  profile: z.string().min(1),
  remoteRunId: z.string().min(1),
  /** The workspace and the principal there that the run was admitted under. */
  workspaceId: z.string().min(1),
  principalId: z.string().min(1),
});
export type StepRun = Omit<z.infer<typeof StepRunSchema>, "version">;

export class StepRuns {
  private readonly receipts: DelegationReceipts;
  constructor(private readonly receiptsDir: string) {
    this.receipts = new DelegationReceipts(receiptsDir);
  }

  private file(parentRunId: string, stepRunId: string): string {
    const name = createHash("sha256").update(`${parentRunId}\n${stepRunId}`).digest("hex").slice(0, 40);
    return join(this.receiptsDir, "steps", `${name}.json`);
  }

  /** Durable before it returns. Throws if this attempt is on record with another run. */
  record(step: StepRun): void {
    const target = this.file(step.parentRunId, step.stepRunId);
    const known = this.read(step.parentRunId, step.stepRunId);
    if (known) {
      if (isDeepStrictEqual(known, { ...step })) return;
      throw new Error(`the attempt is on record with another remote run, ${known.remoteRunId}`);
    }
    mkdirSync(join(this.receiptsDir, "steps"), { recursive: true, mode: 0o700 });
    const staged = `${target}.${randomUUID()}.tmp`;
    const fd = openSync(staged, "wx", 0o600);
    try {
      try {
        writeSync(fd, JSON.stringify(StepRunSchema.parse({ ...step, version: 1 })));
        fsyncSync(fd);
      } finally {
        closeSync(fd);
      }
      renameSync(staged, target);
    } catch (error) {
      rmSync(staged, { force: true });
      throw error;
    }
  }

  private read(parentRunId: string, stepRunId: string): StepRun | undefined {
    let text: string;
    try {
      text = readFileSync(this.file(parentRunId, stepRunId), "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
      throw error;
    }
    const { version: _version, ...step } = StepRunSchema.parse(JSON.parse(text));
    if (step.parentRunId !== parentRunId || step.stepRunId !== stepRunId)
      throw new Error("the record of a delegated step does not match the step");
    return step;
  }

  /**
   * The run `stepRunId` followed; `"unknown"` when the step was delegated and that is not recorded;
   * undefined when it was not delegated. `delegationId` is the step's first attempt.
   */
  find(parentRunId: string, stepRunId: string, delegationId: string): StepRun | "unknown" | undefined {
    const step = this.read(parentRunId, stepRunId);
    if (step) return step;
    const receipt = this.receipts.read(parentRunId, delegationId);
    if (!receipt) return undefined;
    const { generation, remoteRunId, profile, binding } = receipt;
    if (generation !== 0 || remoteRunId === undefined) return "unknown";
    const { workspaceId, principalId } = binding;
    return { parentRunId, stepRunId, profile, remoteRunId, workspaceId, principalId };
  }
}
