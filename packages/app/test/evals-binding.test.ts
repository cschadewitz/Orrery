/**
 * Evals bound to the connection they were shown under (#2475): the main process's half. Starting an
 * experiment spends money and cancelling one cannot be undone, so each is refused before any daemon
 * is touched when the daemon or the grant is not the one the person was looking at. The fence itself
 * is `bound-calls.ts`, which `ui-binding.test.ts` holds case by case; this holds that every evals call
 * is behind it, and that neither of its fields reaches the daemon, whose params are strict.
 */
import { describe, expect, it, vi } from "vitest";
import { EvalsCancelParamsSchema, EvalsStartParamsSchema, EvalsSuitesSaveParamsSchema } from "@orrery/protocol";
import { evalsBindingHandlers, type EvalsClient } from "../src/main/evals-binding.js";
import { uiConnectionBinding } from "../src/ui-connection-binding.js";

const experimentId = "exp_01M4M9P6D2S8YB3K7VQ1ZN5TCE";
const digest = `sha256:${"a".repeat(64)}`;
const start = { experimentId, suiteId: "refunds", suiteRevision: digest, trials: 4, planRevision: digest };

function setup() {
  const connection = {
    epoch: 1,
    authority: 1 as number | undefined,
    identity: { workspaceId: "ws", instanceId: "in" },
  };
  const methods = {
    evalsSuitesList: vi.fn(() => Promise.resolve({ suites: [] })),
    evalsExperimentsList: vi.fn(() => Promise.resolve({ experiments: [], unreadable: [] })),
    evalsExperimentsGet: vi.fn(() => Promise.resolve({ experiment: {}, report: {} })),
    evalsTrialsList: vi.fn(() => Promise.resolve({ trials: [], total: 0 })),
    evalsPlan: vi.fn(() => Promise.resolve({ experimentId })),
    evalsStart: vi.fn(() => Promise.resolve({ experiment: {} })),
    evalsCancel: vi.fn(() => Promise.resolve({ experiment: {} })),
    evalsSuitesGet: vi.fn(() => Promise.resolve({ file: "refunds.yaml", revision: digest, document: {} })),
    evalsSuitesChoices: vi.fn(() => Promise.resolve({ workflows: [] })),
    evalsSuitesCheck: vi.fn(() => Promise.resolve({ savable: true })),
    evalsCasesFromRun: vi.fn(() => Promise.resolve({ case: { id: "one" } })),
    evalsSuitesSave: vi.fn(() => Promise.resolve({ file: "refunds.yaml", revision: digest })),
  };
  const client = vi.fn(() => methods as unknown as EvalsClient);
  const binding = (): string => uiConnectionBinding(connection.epoch, connection.authority, connection.identity)!;
  return {
    connection,
    methods,
    client,
    binding,
    handlers: evalsBindingHandlers({ connection: () => connection, client }),
  };
}

describe("evals bound to their connection", () => {
  it("answers each read with its binding, and refuses it from any other connection unasked", async () => {
    const { handlers, connection, client, binding } = setup();
    const at = binding();
    const reads = [
      (expected: string) => handlers.suites({ expected }),
      (expected: string) => handlers.experiments({ expected }),
      (expected: string) => handlers.experiment({ expected, experimentId }),
      (expected: string) => handlers.trials({ expected, experimentId }),
      (expected: string) => handlers.plan({ expected, suiteId: "refunds" }),
      (expected: string) => handlers.suite({ expected, file: "refunds.yaml" }),
      (expected: string) => handlers.choices({ expected }),
      (expected: string) => handlers.check({ expected, document: {} }),
      (expected: string) => handlers.caseFromRun({ expected, runId: "run_1" }),
    ];
    for (const read of reads) expect(await read(at)).toMatchObject({ binding: at });
    client.mockClear();
    connection.epoch = 2;
    for (const read of reads) await expect(read(at)).rejects.toMatchObject({ error: { code: "CONNECTION_STALE" } });
    expect(client).not.toHaveBeenCalled();
  });

  it("starts and cancels only under the binding they were shown on, for the daemon or the grant", async () => {
    const { handlers, connection, methods, client, binding } = setup();
    const at = binding();
    await handlers.start({ ...start, binding: at });
    await handlers.cancel({ experimentId, binding: at });
    expect(methods.evalsStart).toHaveBeenCalledWith(start);
    expect(methods.evalsCancel).toHaveBeenCalledWith({ experimentId });
    expect(EvalsStartParamsSchema.safeParse(start).success).toBe(true);
    expect(EvalsCancelParamsSchema.safeParse({ experimentId }).success).toBe(true);

    client.mockClear();
    connection.authority = 2;
    await expect(handlers.start({ ...start, binding: at })).rejects.toMatchObject({
      error: { code: "CONNECTION_STALE" },
    });
    connection.authority = undefined;
    await expect(handlers.cancel({ experimentId, binding: at })).rejects.toMatchObject({
      error: { code: "CONNECTION_STALE" },
    });
    expect(client).not.toHaveBeenCalled();
  });

  it("saves a suite only to the daemon its draft was read from (#2476)", async () => {
    const { handlers, connection, methods, client, binding } = setup();
    const save = { file: "refunds.yaml", expectedRevision: digest, document: { id: "refunds" } };
    const at = binding();
    await handlers.save({ ...save, binding: at });
    expect(methods.evalsSuitesSave).toHaveBeenCalledWith(save);
    expect(EvalsSuitesSaveParamsSchema.safeParse(save).success).toBe(true);

    client.mockClear();
    connection.epoch = 2;
    await expect(handlers.save({ ...save, binding: at })).rejects.toMatchObject({
      error: { code: "CONNECTION_STALE" },
    });
    expect(client).not.toHaveBeenCalled();
  });
});
