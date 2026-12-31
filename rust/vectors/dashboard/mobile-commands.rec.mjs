// What a phone's command is known by: the revision of its presentation, the digest its record keeps in
// devices.json and its key in the retry journal, which a daemon of either language must read back; and
// the fixed error each failure becomes.
import { generateKeyPairSync, sign } from "node:crypto";
import { OrreryError } from "@orrery/core";
import { ProtocolFault, mobileCommandSigningMessage } from "@orrery/protocol";
import { DeviceRegistry } from "../../../packages/daemon/src/auth/devices.js";
import {
  commandDigest,
  MobileCommands,
  sanitizeMobileCommandError,
} from "../../../packages/daemon/src/mobile-commands.js";

const AT = "2026-12-10T10:00:00.000Z";
const CREDENTIAL = "credential-1";

/**
 * Prepare, submit and submit again one command that `presented` describes. A phone's answer is never
 * applied: its first submission is refused and leaves no record, and the second is of one that an
 * earlier build recorded and settled.
 */
async function submitted({ workspaceId, enrollmentId, policyRevision, commandId, kind, target, payload, presented }) {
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
  const settled = async (idempotencyKey) => {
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
        present: async () => presented,
        submit: (_target, _payload, _basis, idempotencyKey) => settled(idempotencyKey),
        status: (_target, idempotencyKey) => settled(idempotencyKey),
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
  const first = await submit();
  if (kind === "answer") {
    const digest = commandDigest(kind, target, payload, presentationRevision);
    const { basis } = presented;
    await registry.transaction((draft) => {
      draft.devices[0].commands.push({ commandId, kind, digest, nonce, presentationRevision, basis, target, at: AT });
    });
  }
  const receipts = [first, await submit()];
  const records = registry.read().devices[0].commands;
  const { nonce: _spent, ...record } = records[0];
  return { presentation, records: records.length, record, key, receipts };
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

export default {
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
