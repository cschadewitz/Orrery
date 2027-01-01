// What a phone's command is known by: the revision of its presentation, the digest its record keeps in
// devices.json and its key in the retry journal, which a daemon of either language must read back; and
// the fixed error each failure becomes.
import { generateKeyPairSync, sign } from "node:crypto";
import { OrreryError } from "@orrery/core";
import { OpenInputViewSchema, ProtocolFault, mobileCommandSigningMessage } from "@orrery/protocol";
import { DeviceRegistry } from "../../../packages/daemon/src/auth/devices.js";
import {
  MobileCommands,
  phoneSafeGate,
  sanitizeMobileCommandError,
} from "../../../packages/daemon/src/mobile-commands.js";

const AT = "2026-12-10T10:00:00.000Z";
const CREDENTIAL = "credential-1";

/**
 * Prepare, submit and submit again one command that `presented` describes. `changed` is what the
 * handler presents once the phone has it, and `later` what it presents once the first submission is
 * done. `unsettled` is what the journal then says of that one, when it has no receipt.
 */
async function submitted(described) {
  const { workspaceId, enrollmentId, policyRevision, commandId, kind, target, payload, unsettled } = described;
  let { presented } = described;
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
  const confirmKey = publicKey.export({ format: "der", type: "spki" }).toString("base64");
  const scope = { workflows: "*", runs: "all" };
  const registry = new DeviceRegistry({});
  await registry.transaction((draft) => {
    draft.devices.push({
      enrollmentId,
      principal: "owner",
      credentialId: CREDENTIAL,
      deviceKey: confirmKey,
      confirmKey,
      label: "phone",
      platform: "ios",
      appVersion: "1.0.0",
      scope,
      policy: { mode: "commands" },
      policyRevision,
      createdAt: AT,
      expiresAt: "2026-12-11T10:00:00.000Z",
    });
  });
  const viewer = {
    principal: { id: "owner", kind: "credential", credentialId: CREDENTIAL, permissions: new Set(), scope },
    enrollmentId,
    policyRevision,
    credentialExpiresAt: "2026-12-11T10:00:00.000Z",
    policy: { mode: "commands" },
    confirmKey,
  };
  const authority = { current: () => viewer };
  let key;
  const calls = [];
  const settled = (idempotencyKey) => {
    key = idempotencyKey;
    return { state: "resolved", replayed: false, outcome: "recorded", runId: target.runId };
  };
  const commands = new MobileCommands({
    facade: { admitDevice: (asking) => asking.current() },
    registry,
    workspaceId,
    handlers: [
      {
        kind,
        async present() {
          calls.push("present");
          return presented;
        },
        async submit(_target, _payload, basis, idempotencyKey) {
          calls.push(`submit ${basis}`);
          return settled(idempotencyKey);
        },
        async status(_target, idempotencyKey) {
          calls.push("status");
          return unsettled === undefined ? settled(idempotencyKey) : { state: unsettled };
        },
      },
    ],
    now: () => new Date(AT),
  });
  const { nonce, ...presentation } = await commands.prepare({ kind, target, payload }, authority);
  if (nonce === undefined) return { presentation };
  const { presentationRevision } = presentation;
  const signed = { workspaceId, enrollmentId, commandId, kind, presentationRevision, nonce, target, payload };
  const signature = sign("sha256", Buffer.from(mobileCommandSigningMessage(signed), "utf8"), privateKey);
  const params = { commandId, kind, target, payload, presentationRevision, signature: signature.toString("base64") };
  const submit = () => commands.submit(params, authority).catch(({ code, details }) => ({ code, details }));
  presented = described.changed ?? presented;
  const first = await submit();
  presented = described.later ?? presented;
  const receipts = [first, await submit()];
  const [recorded, ...more] = registry.read().devices[0].commands ?? [];
  const { nonce: _spent, ...record } = recorded ?? {};
  return { presentation, record, more: more.length, key, calls, receipts };
}

const command = {
  workspaceId: "2a1c0f3e-7a53-4a5e-9f27-0c8c1f3b7f10",
  enrollmentId: "enrollment-0a1b2c3d",
  policyRevision: "policy-4e5f6071",
  commandId: "0123456789abcdef0123456789abcdef",
};
const answer = {
  ...command,
  kind: "answer",
  target: { stepRunId: "step_1", runId: "run_1", requestId: "hin_1" },
  payload: { optionId: "approve" },
};
const artifacts = Array.from({ length: 101 }, (_, i) => `art_${i}`);
const recorded = { consequence: "ANSWER_RECORD_ONLY", values: { runId: "run_1", optionId: "approve" } };

const phoneGate = {
  shape: "continue-or-stop",
  workflowId: "release",
  stepName: "deploy",
  continueOptionId: "ship",
  stopOptionId: "halt",
};
const gate = {
  consequence: "ANSWER_CONTINUE",
  values: { runId: "run_1", optionId: "ship", workflowId: "release", stepName: "deploy" },
  evidence: { completeness: "complete", artifactIds: ["art_1"] },
  options: ["ship", "halt"],
  phoneGate,
  basis: "phone-gate-v1:pr1_c87d2f4f9076cfb4b45d7922c6aec29765488cfa",
};
const stopped = { consequence: "ANSWER_STOP", values: { ...gate.values, optionId: "halt" } };
const continues = { ...answer, payload: { optionId: "ship" }, presented: gate };
const gone = { ...recorded, evidence: gate.evidence, blocked: "not-available", basis: gate.basis };

const CODES = {
  OrreryError: [
    "MOBILE_COMMAND_REFUSED",
    "RETRY_CONFLICT",
    "RETRY_LIMIT",
    "RUN_STATE",
    "RUN_NOT_FOUND",
    "RUN_LEASED",
    "WORKFLOW_NOT_FOUND",
    "WORKFLOW_REVISION_MISMATCH",
    "ARTIFACT_MISSING",
    "NOT_SUPPORTED",
    "MOBILE_RATE_LIMITED",
    "MOBILE_UNAVAILABLE",
    "INTERNAL",
  ],
  ProtocolFault: [
    "AUTH_REQUIRED",
    "AUTH_INVALID",
    "AUTH_FORBIDDEN",
    "PROTOCOL_MESSAGE",
    "PROTOCOL_METHOD",
    "INPUT_STALE",
    "INPUT_ANSWERED",
    "INPUT_OPTION_UNKNOWN",
    "RUN_NOT_WAITING",
    "RUN_LEASED_ELSEWHERE",
  ],
  Error: ["none"],
};
const REASONS = [
  "kind-unknown",
  "kind-reserved",
  "not-in-catalog",
  "not-available",
  "evidence-incomplete",
  "stale",
  "nonce",
  "signature",
  "conflict",
  "no such reason",
];

/** A gate as the read model gives it, once it has verified the mark. */
const listed = {
  id: "hin_1",
  presentationRevision: "pr1_0",
  kind: "decision",
  question: "Ship it?",
  options: [
    { id: "ship", label: "Ship" },
    { id: "hold", label: "Hold" },
  ],
  context: {},
  runId: "run_1",
  runName: "Release",
  stepRunId: "step_1",
  requestedAt: AT,
  waitingMs: 1,
  artifacts: [],
  nodeId: "deploy",
  phoneGate: {
    shape: "continue-or-stop",
    workflowId: "release",
    stepName: "deploy",
    continueOptionId: "ship",
    stopOptionId: "hold",
  },
};
const boundary = {
  target: {
    runId: listed.runId,
    stepRunId: listed.stepRunId,
    requestId: listed.id,
    destinationId: "draft",
    expectedRevision: "rev_1",
  },
  capability: {
    actionId: "hold",
    destinationNodeId: "draft",
    composition: "replace-revision-slot",
    payload: { kind: "text", maxBytes: 4096 },
  },
  destinationDescription: "The draft",
};
const live = {
  target: {
    runId: listed.runId,
    stepRunId: listed.stepRunId,
    requestId: listed.id,
    instanceId: "i",
    sessionId: "s",
    turnId: "t",
    invocationId: "n",
  },
  state: "pending",
};
const marked = (changes) => ({ phoneGate: { ...listed.phoneGate, ...changes } });
const [ship, hold] = listed.options;
const other = { id: "other", label: "Other" };

export default {
  safe: {
    run: (input) => phoneSafeGate(OpenInputViewSchema.parse(input)),
    cases: Object.entries({
      "as it was verified": {},
      "its options the other way round": { options: [hold, ship] },
      "what the options do the other way round": marked({ continueOptionId: "hold", stopOptionId: "ship" }),
      "not marked": { phoneGate: undefined },
      "of a shape that is not known": marked({ shape: "approve-or-reject" }),
      "a permission": { kind: "permission" },
      "a question": { kind: "question" },
      "asked live": { live },
      "a boundary of revision": { revision: boundary },
      "an option that only a revision may take": { revisionActionId: "hold" },
      "without a revision of what it shows": { presentationRevision: undefined },
      "one option that does both": marked({ stopOptionId: "ship" }),
      "one option": { options: [ship] },
      "three options": { options: [ship, hold, other] },
      "the same option twice": { options: [ship, ship] },
      "another option in place of the one that stops": { options: [ship, other] },
      "another option in place of the one that continues": { options: [other, hold] },
    }).map(([name, changes]) => ({ name, input: { ...listed, ...changes } })),
  },
  submitted: {
    run: submitted,
    cases: [
      {
        name: "an answer",
        input: {
          ...answer,
          presented: {
            ...recorded,
            evidence: { completeness: "complete", artifactIds: ["art_2", "art_1"] },
            options: ["approve", "reject"],
            basis: "pr1_c87d2f4f9076cfb4b45d7922c6aec29765488cfa",
          },
        },
      },
      {
        name: "an answer whose ids need escapes",
        input: {
          ...answer,
          target: { ...answer.target, requestId: 'hin "1" \\ é 😀 \u2028' },
          payload: { optionId: "é</script>" },
          presented: {
            ...recorded,
            values: { runId: "{optionId}", optionId: "é</script>" },
            evidence: { completeness: "complete", artifactIds: [] },
            options: ["é</script>"],
            basis: 'a "basis"\n',
          },
        },
      },
      {
        name: "more than a page of artifacts and options",
        input: {
          ...answer,
          presented: {
            ...recorded,
            evidence: { completeness: "truncated", artifactIds: artifacts },
            options: artifacts,
            basis: "none",
          },
        },
      },
      {
        name: "a cancel",
        input: {
          ...command,
          kind: "cancel",
          target: { runId: "run_1" },
          payload: {},
          presented: {
            consequence: "CANCEL_RUN",
            values: { runId: "run_1" },
            evidence: { completeness: "complete", artifactIds: [] },
            basis: "open",
          },
        },
      },
      {
        name: "nothing to confirm",
        input: {
          ...answer,
          presented: {
            ...recorded,
            evidence: { completeness: "omitted", artifactIds: [] },
            blocked: "not-available",
            basis: "absent",
          },
        },
      },
      {
        name: "an answer of an earlier build that never settled",
        input: {
          ...answer,
          unsettled: "absent",
          presented: {
            ...recorded,
            evidence: { completeness: "complete", artifactIds: [] },
            options: ["approve"],
            basis: "pr1_c87d2f4f9076cfb4b45d7922c6aec29765488cfa",
          },
        },
      },
      { name: "a phone gate's answer", input: continues },
      {
        name: "a phone gate that is stopped",
        input: { ...continues, payload: { optionId: "halt" }, presented: { ...gate, ...stopped } },
      },
      {
        name: "a phone gate whose step's name needs escapes",
        input: {
          ...continues,
          presented: {
            ...gate,
            values: { ...gate.values, stepName: '{runId} "é" \\ 😀' },
            phoneGate: { ...phoneGate, stepName: '{runId} "é" \\ 😀' },
          },
        },
      },
      {
        name: "a phone gate with more evidence than a page",
        input: {
          ...continues,
          presented: {
            ...gate,
            evidence: { completeness: "truncated", artifactIds: artifacts },
            blocked: "evidence-incomplete",
          },
        },
      },
      ...Object.entries({
        "whose options have changed places": {
          ...gate,
          phoneGate: { ...phoneGate, continueOptionId: "halt", stopOptionId: "ship" },
        },
        "whose step has another name": { ...gate, phoneGate: { ...phoneGate, stepName: "deploy-prod" } },
        "of another workflow": { ...gate, phoneGate: { ...phoneGate, workflowId: "release-2" } },
        "of another shape": { ...gate, phoneGate: { ...phoneGate, shape: "yes-or-no" } },
        "that is none any more": gone,
      }).flatMap(([what, changed]) => [
        { name: `a phone gate ${what} when it is confirmed`, input: { ...continues, changed } },
        {
          name: `a phone gate ${what} when its answer is finished`,
          input: { ...continues, later: changed, unsettled: "in-progress" },
        },
        { name: `a phone gate ${what} once its answer has settled`, input: { ...continues, later: changed } },
      ]),
      ...["absent", "in-progress"].map((unsettled) => ({
        name: `a phone gate's answer that was interrupted: ${unsettled}`,
        input: { ...continues, unsettled },
      })),
    ],
  },
  failures: {
    run: ({ class: kind, code, details }) => {
      const words = "words of a run";
      const error =
        kind === "ProtocolFault"
          ? new ProtocolFault(code, words)
          : kind === "OrreryError"
            ? new OrreryError(code, words, details)
            : new Error(words);
      const fixed = sanitizeMobileCommandError(error);
      return { code: fixed.code, message: fixed.message, ...(fixed.details ? { details: fixed.details } : {}) };
    },
    *cases() {
      for (const [kind, codes] of Object.entries(CODES))
        for (const code of codes) yield { name: `${kind} ${code}`, input: { class: kind, code } };
      for (const reason of REASONS)
        yield {
          name: `refused: ${reason}`,
          input: { class: "OrreryError", code: "MOBILE_COMMAND_REFUSED", details: { retryable: true, reason } },
        };
    },
  },
};
