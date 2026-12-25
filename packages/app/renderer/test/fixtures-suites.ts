/**
 * The files of `evals/` as the daemon's `EvalSuitesService` keeps them (#2476), over the fake bridge:
 * a save needs the revision that was read, a refused one writes nothing, and what is saved is in the
 * suites list. What a check says is the test's to script, but for the little that makes a suite whole.
 */
import {
  EVALS_EDIT_METHODS,
  EVALS_READ_METHODS,
  EVALS_WRITE_METHODS,
  type EvalProblemView,
  type EvalSuiteDocument,
  type EvalWorkflowOffer,
  type EvalsCasesFromRunResult,
  type EvalsSuitesChoicesResult,
  type EvalsSuitesSaveParams,
  type ProtocolError,
} from "@orrery/protocol";
import type { BridgeResult } from "../../src/bridge.js";
import type { FakeBridge } from "./fake-bridge.js";
import { digest, installEvals, suiteView, type EvalStore } from "./fixtures-evals.js";

export const FILE = "refund-answers.yaml";

export const suiteDocument = (): EvalSuiteDocument => ({
  id: "refund-answers",
  name: "Refund answers",
  target: { workflow: "support-answer" },
  variants: [{ id: "current" }, { id: "shorter-prompt", overrides: { templatePack: "short" } }],
  cases: [
    { id: "late-refund", vars: { question: "May I return it after 40 days?" } },
    { id: "gift", description: "A gift without a receipt", vars: { question: "I have no receipt" } },
  ],
  graders: [{ id: "says-no", type: "text", artifact: "answer.md", contains: "30 days" }],
  repeats: 2,
});

export const OFFER: EvalWorkflowOffer = {
  id: "support-answer",
  version: "3",
  versions: ["3", "2"],
  inputSchema: {
    fields: {
      question: { type: "string", required: true, description: "What the customer asks." },
      days: { type: "integer" },
      tone: { type: "string", enum: ["plain", "warm"] },
      apiKey: { type: "string", sensitive: true },
    },
  },
  questions: [{ nodeId: "approve", options: ["send", "hold"] }],
  artifacts: ["answer.md"],
  partial: false,
};

export interface SuiteFiles extends EvalStore {
  files: Map<string, { n: number; document: EvalSuiteDocument }>;
  choices: EvalsSuitesChoicesResult;
  /** Added to every check of a document it answers for. */
  problems: (document: EvalSuiteDocument) => readonly EvalProblemView[];
  canCompare: boolean;
  runCase: EvalsCasesFromRunResult;
  /** Somebody else's edit. */
  write: (file: string, document: EvalSuiteDocument) => void;
}

const ok = <T>(result: T): BridgeResult<T> => ({ ok: true, result });
const no = (error: ProtocolError): BridgeResult<never> => ({ ok: false, error });

export function installSuites(fake: FakeBridge, methods: readonly string[] = EVALS_EDIT_METHODS): SuiteFiles {
  const evals = installEvals(fake, [...EVALS_READ_METHODS, ...EVALS_WRITE_METHODS, ...methods]);
  const files: SuiteFiles["files"] = new Map([[FILE, { n: 100, document: suiteDocument() }]]);
  const store: SuiteFiles = Object.assign(evals, {
    files,
    choices: {
      workflows: [
        { id: "support-answer", name: "Support answer" },
        { id: "triage", name: "Triage" },
      ],
      templates: ["support/answer"],
      packs: ["short"],
      agents: [{ id: "claude", model: "opus" }, { id: "codex" }],
      roles: ["writer"],
    },
    problems: () => [],
    canCompare: true,
    runCase: {
      case: { id: "from-run", vars: { question: "Where is it?" } },
      workflow: { id: "support-answer", version: "3" },
      missing: [{ name: "apiKey", message: "is protected, so its value was left out" }],
      notes: ["The run started from uncommitted work."],
    },
    write: (file: string, document: EvalSuiteDocument) =>
      void files.set(file, { n: (files.get(file)?.n ?? 100) + 1, document }),
  });
  const form = (document: EvalSuiteDocument): EvalProblemView[] => {
    const target = document["target"] as Record<string, unknown> | undefined;
    return [
      ...(document["id"] ? [] : [{ path: "id", message: "is needed" }]),
      ...(target?.["workflow"] || target?.["template"] ? [] : [{ path: "target.workflow", message: "is needed" }]),
      ...(typeof (document["repeats"] ?? 3) === "number" ? [] : [{ path: "repeats", message: "expected a number" }]),
    ];
  };
  const missing = (file: string) =>
    no({ code: "EVAL_INVALID", message: `there is no suite file ${file} in evals/`, details: { reason: "missing" } });

  fake.script({
    "evals.suites.get": ({ file }) => {
      const held = files.get(file);
      return held === undefined ? missing(file) : ok({ file, revision: digest(held.n), document: held.document });
    },
    "evals.suites.choices": () => ok(store.choices),
    "evals.suites.check": ({ document }) => {
      const wrong = form(document);
      const target = document["target"] as { workflow?: string } | undefined;
      return ok({
        savable: wrong.length === 0,
        problems: wrong.length > 0 ? wrong : [...store.problems(document)],
        warnings: [],
        omittedProblems: 0,
        ...(wrong.length === 0 ? { canCompare: store.canCompare } : {}),
        workflows: target?.workflow === OFFER.id ? [OFFER] : [],
      });
    },
    "evals.suites.save": ({ file, expectedRevision, document }: EvalsSuitesSaveParams) => {
      const held = files.get(file);
      if (expectedRevision === null ? held !== undefined : held === undefined || digest(held.n) !== expectedRevision) {
        return no({ code: "REVISION_STALE", message: `${file} was changed after this was read. Nothing was saved` });
      }
      store.write(file, document);
      const view = suiteView({ id: String(document["id"]), name: String(document["name"] ?? document["id"]) });
      if (!store.suites.some((suite) => suite.file === file)) store.suites = [...store.suites, view];
      return ok({ file, revision: digest(files.get(file)!.n), document, view });
    },
    "evals.cases.fromRun": () => ok(store.runCase),
  });
  return store;
}
