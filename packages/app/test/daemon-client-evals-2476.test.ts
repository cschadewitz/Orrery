/**
 * Writing eval suites on `DaemonClient` (#2476, incubating): each call goes out under its own method
 * name with the params it was given, and its answer is parsed against the protocol's schema. Tested
 * at the client's `call` seam, as `daemon-client-evals-2475.test.ts` does for the rest of `evals.*`.
 */
import { expect, it, vi } from "vitest";
import {
  EVALS_CASES_FROM_RUN_METHOD,
  EVALS_SUITES_CHECK_METHOD,
  EVALS_SUITES_CHOICES_METHOD,
  EVALS_SUITES_GET_METHOD,
  EVALS_SUITES_SAVE_METHOD,
} from "@orrery/protocol";
import { DaemonClient } from "../src/client/daemon-client.js";

const file = "refund-answers.yaml";
const revision = `sha256:${"1".repeat(64)}`;
const runId = "run_01M4M9P6D2S8YB3K7VQ1Z00001";
const document = { id: "refund-answers", target: { workflow: "support-answer" }, cases: [{ id: "late" }] };

it("sends each call under its own method, and refuses an answer that is not the method's", async () => {
  const client = new DaemonClient("ws://127.0.0.1:1");
  const view = { file: `evals/${file}`, problems: [], warnings: [], omittedProblems: 0 };
  const answers: Record<string, unknown> = {
    [EVALS_SUITES_GET_METHOD]: { file, revision, document },
    [EVALS_SUITES_CHOICES_METHOD]: { workflows: [], templates: [], packs: ["short"], agents: [], roles: [] },
    [EVALS_SUITES_CHECK_METHOD]: { savable: true, problems: [], warnings: [], omittedProblems: 0, workflows: [] },
    [EVALS_CASES_FROM_RUN_METHOD]: {
      case: { id: "from-run" },
      workflow: { id: "support-answer", version: "3" },
      missing: [],
      notes: [],
    },
    [EVALS_SUITES_SAVE_METHOD]: { file, revision, document, view },
  };
  const seen: { method: string; params: unknown }[] = [];
  vi.spyOn(client, "call").mockImplementation(
    (method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
      seen.push({ method, params });
      return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
    },
  );
  const save = { file, expectedRevision: revision, document };

  expect((await client.evalsSuitesGet({ file })).document).toEqual(document);
  expect((await client.evalsSuitesChoices()).packs).toEqual(["short"]);
  expect((await client.evalsSuitesCheck({ document })).savable).toBe(true);
  expect((await client.evalsCasesFromRun({ runId })).workflow.version).toBe("3");
  expect((await client.evalsSuitesSave(save)).revision).toBe(revision);
  expect(seen).toEqual([
    { method: EVALS_SUITES_GET_METHOD, params: { file } },
    { method: EVALS_SUITES_CHOICES_METHOD, params: {} },
    { method: EVALS_SUITES_CHECK_METHOD, params: { document } },
    { method: EVALS_CASES_FROM_RUN_METHOD, params: { runId } },
    { method: EVALS_SUITES_SAVE_METHOD, params: save },
  ]);

  // A malformed answer is refused by the schema, not handed to the renderer.
  for (const method of Object.keys(answers)) answers[method] = { experiments: "no" };
  await expect(client.evalsSuitesGet({ file })).rejects.toThrow();
  await expect(client.evalsSuitesChoices()).rejects.toThrow();
  await expect(client.evalsSuitesCheck({ document })).rejects.toThrow();
  await expect(client.evalsCasesFromRun({ runId })).rejects.toThrow();
  await expect(client.evalsSuitesSave(save)).rejects.toThrow();
});
