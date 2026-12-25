/**
 * The mobile command contract (#476, schema minor 1, protocol 2.124) against the shared
 * fixtures: every command body parses, a presentation is actionable exactly when it carries a
 * nonce, the signing bytes are the ones `commands.json` holds, and a read-only (minor 0) reader
 * of a commands session stays a read-only reader. As of 2.172, an answer's options are discovered
 * with an empty payload, never with a nonce, and only for a gate whose option ids are readable.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { z } from "zod";
import {
  MOBILE_ANSWER_DISCOVERY_PAYLOAD,
  MOBILE_CAPABILITIES,
  MOBILE_COMMAND_METHODS,
  MOBILE_COMMAND_REFUSALS,
  MOBILE_COMMAND_SHAPES,
  MOBILE_COMMANDS_CAPABILITY,
  MOBILE_CONSEQUENCES,
  MOBILE_METHODS,
  MOBILE_OPTION_DISCOVERY_MINOR,
  MOBILE_READABLE_OPTION_IDS,
  MOBILE_RESERVED_COMMAND_KINDS,
  MobileCatalogResultSchema,
  MobileCommandPrepareParamsSchema,
  MobileCommandPresentationSchema,
  MobileCommandReceiptSchema,
  MobileCommandSubmitParamsSchema,
  MobileSessionDataSchema,
  mobileCommandSigningMessage,
  mobileConsequenceText,
  mobileOptionsReadable,
  pairingProofMessage,
  PROTOCOL_VERSION,
} from "../src/index.js";

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Json = any;
const fixture = (name: string) =>
  JSON.parse(readFileSync(new URL(`../fixtures/mobile-v1/${name}`, import.meta.url), "utf8")) as Record<string, Json>;
const commands = fixture("commands.json");
const packets = fixture("packets.json");
const commandCases = JSON.parse(
  readFileSync(new URL("../fixtures/mobile-v1/command-cases.json", import.meta.url), "utf8"),
) as {
  id: string;
  base: string;
  schema: "catalog" | "presentation" | "receipt";
  changes: { path: string; value?: unknown; remove?: boolean }[];
  decode: "accept" | "reject";
  reason?: "invalid";
  path?: string;
}[];
const COMMAND_SCHEMAS: Record<"catalog" | "presentation" | "receipt", z.ZodType> = {
  catalog: MobileCatalogResultSchema,
  presentation: MobileCommandPresentationSchema,
  receipt: MobileCommandReceiptSchema,
};

/** The fixtures' patch dialect (README.md, "Cases") over a commands.json entry. */
function materializeCommand(entry: (typeof commandCases)[number]): Json {
  const result = structuredClone(commands[entry.base]);
  for (const change of entry.changes) {
    const parts = change.path
      .slice(1)
      .split("/")
      .map((part) => part.replaceAll("~1", "/").replaceAll("~0", "~"));
    const last = parts.pop()!;
    const target = parts.reduce((at, part) => at[part], result);
    if (change.remove) delete target[last];
    else target[last] = structuredClone(change.value);
  }
  return result;
}

describe("mobile command contract", () => {
  it("parses every command body in the shared fixtures", () => {
    expect(MobileCatalogResultSchema.safeParse(commands.catalog).success).toBe(true);
    for (const id of ["presentation", "presentation-blocked", "presentation-cancel", "presentation-options"])
      expect(MobileCommandPresentationSchema.safeParse(commands[id]).success, id).toBe(true);
    expect(MobileCommandSubmitParamsSchema.safeParse(commands.submit).success).toBe(true);
    for (const id of [
      "receipt-resolved",
      "receipt-replayed",
      "receipt-requested",
      "receipt-in-progress",
      "receipt-absent",
      "receipt-unknown",
    ])
      expect(MobileCommandReceiptSchema.safeParse(commands[id]).success, id).toBe(true);
    expect(MOBILE_COMMAND_REFUSALS).toContain(commands.refused.details.reason);
    expect(commands["refused-launch"].details.reason).toBe("not-available");
  });

  it("decodes or refuses every case in command-cases.json, naming zod's first path", () => {
    expect(commandCases.length).toBeGreaterThan(0);
    for (const entry of commandCases) {
      const parsed = COMMAND_SCHEMAS[entry.schema].safeParse(materializeCommand(entry));
      if (entry.decode === "accept") {
        expect(parsed.success, entry.id).toBe(true);
      } else {
        expect(parsed.success, entry.id).toBe(false);
        expect(entry.reason, entry.id).toBe("invalid");
        expect(parsed.error?.issues[0]?.path.join("."), entry.id).toBe(entry.path);
      }
    }
  });

  it("serves no launch: the catalog lists answer and cancel, and pins no workflow", () => {
    expect(commands.catalog.commands.map((c: { kind: string }) => c.kind)).toEqual(["answer", "cancel"]);
    expect(commands.catalog.launch).toEqual([]);
  });

  it("is actionable exactly when it carries a nonce, and blocked says why otherwise", () => {
    const { nonce: _nonce, ...withoutNonce } = commands.presentation;
    expect(MobileCommandPresentationSchema.safeParse(withoutNonce).success).toBe(false);
    expect(MobileCommandPresentationSchema.safeParse({ ...commands.presentation, blocked: "stale" }).success).toBe(
      false,
    );
    expect(
      MobileCommandPresentationSchema.safeParse({ ...commands["presentation-blocked"], nonce: "x".repeat(40) }).success,
    ).toBe(false);
  });

  it("discovers an answer's options with no option named, never actionable, and lists them only then (2.172)", () => {
    expect(MOBILE_OPTION_DISCOVERY_MINOR).toBe(172);
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(MOBILE_OPTION_DISCOVERY_MINOR);
    // The parameters: an answer with an empty payload. Only a preparation takes it.
    const params = { kind: "answer", target: commands.presentation.target, payload: {} };
    expect(MobileCommandPrepareParamsSchema.safeParse(params).success).toBe(true);
    expect(MOBILE_ANSWER_DISCOVERY_PAYLOAD.safeParse({}).success).toBe(true);
    expect(MOBILE_ANSWER_DISCOVERY_PAYLOAD.safeParse({ optionId: "approve" }).success).toBe(false);
    expect(MOBILE_COMMAND_SHAPES.answer.payload.safeParse({}).success).toBe(false);
    // The answer: option-required, the options, the discovery consequence and no nonce.
    const discovered = MobileCommandPresentationSchema.parse(commands["presentation-options"]);
    expect(discovered).toMatchObject({
      payload: {},
      actionable: false,
      blocked: "option-required",
      options: ["approve", "reject"],
      consequence: { key: "ANSWER_CHOOSE_OPTION" },
    });
    expect(discovered.nonce).toBeUndefined();
    expect(discovered.consequence.text).toBe(
      mobileConsequenceText("ANSWER_CHOOSE_OPTION", { runId: "synthetic-run-1" }),
    );
    // A presentation of a chosen option lists none.
    expect(commands.presentation).not.toHaveProperty("options");
    expect(commands["presentation-blocked"]).not.toHaveProperty("options");
    // option-required is a presentation's word, never one a submission is refused with.
    expect(MOBILE_COMMAND_REFUSALS.at(-1)).toBe("option-required");
  });

  it("offers a gate on a phone only when every option id is one it can word itself", () => {
    expect(MOBILE_READABLE_OPTION_IDS).toEqual(["approve", "reject", "yes", "no", "continue", "stop", "retry", "skip"]);
    expect(mobileOptionsReadable(["approve", "reject"])).toBe(true);
    expect(mobileOptionsReadable(["yes", "no", "skip"])).toBe(true);
    // None, an unknown id beside readable ones, another case, padding or a repeat: the desktop.
    for (const ids of [[], ["approve", "ship-to-prod"], ["Approve"], [" approve"], ["approve", "approve"]])
      expect(mobileOptionsReadable(ids), JSON.stringify(ids)).toBe(false);
  });

  it("signs exactly the bytes commands.json holds, members ordered by name", () => {
    expect(mobileCommandSigningMessage(commands.signing.command)).toBe(commands.signing.message);
    const lines = (commands.signing.message as string).split("\n");
    expect(lines[0]).toBe("orrery-mobile-command-v1");
    expect(lines.slice(-4)).toEqual([
      "target.requestId synthetic-request-1",
      "target.runId synthetic-run-1",
      "target.stepRunId synthetic-step-1",
      "payload.optionId approve",
    ]);
    // A changed field is a different message; no pairing message is ever a command's.
    expect(mobileCommandSigningMessage({ ...commands.signing.command, nonce: "other" })).not.toBe(
      commands.signing.message,
    );
    expect(pairingProofMessage({ pairingId: "p", workspaceId: "w", endpoint: "https://h" }).split("\n")[0]).not.toBe(
      lines[0],
    );
  });

  it("refuses a command value with a newline, so no line can be read as two", () => {
    const params = { ...commands.submit, target: { ...commands.submit.target, runId: "run\nkind launch" } };
    expect(MobileCommandSubmitParamsSchema.safeParse(params).success).toBe(false);
    expect(MOBILE_COMMAND_SHAPES.answer.target.safeParse({ runId: "r", stepRunId: "s" }).success).toBe(false);
    expect(MOBILE_COMMAND_SHAPES.cancel.payload.safeParse({ reason: "free text" }).success).toBe(false);
  });

  it("keeps commands a capability, reserves coordinator.ask and fills only ids into consequences", () => {
    expect(Object.keys(MOBILE_CAPABILITIES)).not.toContain(MOBILE_COMMANDS_CAPABILITY);
    for (const method of MOBILE_COMMAND_METHODS) expect(MOBILE_METHODS).toContain(method);
    expect(MOBILE_RESERVED_COMMAND_KINDS).toEqual(["coordinator.ask"]);
    expect(Object.keys(MOBILE_COMMAND_SHAPES)).not.toContain("coordinator.ask");
    for (const text of Object.values(MOBILE_CONSEQUENCES))
      for (const [, field] of text.matchAll(/\{([A-Za-z]+)\}/g))
        expect(["runId", "workflowId", "optionId"]).toContain(field);
    expect(mobileConsequenceText("CANCEL_RUN", { runId: "run-1" })).toContain("run run-1 ");
    expect(commands.presentation.consequence.text).toBe(
      mobileConsequenceText("ANSWER_RECORD_ONLY", { runId: "synthetic-run-1", optionId: "approve" }),
    );
  });

  it("leaves a minor 0 reader of a commands session a read-only reader", () => {
    const session = {
      ...packets.session.data,
      policy: { mode: "commands" },
      capabilities: [...packets.session.data.capabilities, MOBILE_COMMANDS_CAPABILITY],
    };
    const parsed = MobileSessionDataSchema.parse(session);
    expect(parsed.mode).toBe("read-only");
    // A minor 0 reader knows only the read capabilities: `commands` enables nothing for it.
    expect(parsed.capabilities.filter((c) => Object.hasOwn(MOBILE_CAPABILITIES, c))).toEqual(
      packets.session.data.capabilities,
    );
    expect(MobileSessionDataSchema.safeParse({ ...session, mode: "commands" }).success).toBe(false);
  });
});
