/**
 * Phone gates (#476, protocol 2.172) against the shared fixtures in `phone-gates.json`: the
 * attention item's and the presentation's `phoneGate`, Orrery's own words for it, and the cases
 * every decoder accepts or refuses with zod's first path.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { z } from "zod";
import {
  MOBILE_CONSEQUENCES,
  MOBILE_PHONE_GATE_SHAPES,
  MOBILE_PHONE_GATE_WORDS,
  MobileAttentionPacketSchema,
  MobileCommandPresentationSchema,
  mobileConsequenceText,
  mobilePhoneGateQuestion,
} from "../src/index.js";

type Json = any;
const fixture = JSON.parse(
  readFileSync(new URL("../fixtures/mobile-v1/phone-gates.json", import.meta.url), "utf8"),
) as Record<string, Json>;
const SCHEMAS: Record<string, z.ZodType> = {
  attention: MobileAttentionPacketSchema,
  presentation: MobileCommandPresentationSchema,
};

function materialize(entry: Json): Json {
  const result = structuredClone(fixture[entry.base]);
  for (const change of entry.changes as { path: string; value?: unknown; remove?: boolean }[]) {
    const parts = change.path.slice(1).split("/");
    const last = parts.pop()!;
    const target = parts.reduce((at: Json, part) => at[part], result);
    if (change.remove) delete target[last];
    else target[last] = structuredClone(change.value);
  }
  return result;
}

describe("phone gates in the mobile contract (2.172)", () => {
  it("decodes the fixtures, marker included", () => {
    const attention = MobileAttentionPacketSchema.parse(fixture.attention);
    const [first, second] = attention.data.items as Json[];
    expect(first.phoneGate).toEqual(fixture["presentation-continue"].phoneGate);
    expect(second).not.toHaveProperty("phoneGate");
    for (const id of ["presentation-continue", "presentation-stop"])
      expect(MobileCommandPresentationSchema.parse(fixture[id]).phoneGate, id).toEqual(first.phoneGate);
  });

  it("fills only the workflow id and step name into Orrery's words", () => {
    const gate = fixture.attention.data.items[0].phoneGate;
    expect(MOBILE_PHONE_GATE_SHAPES).toEqual(["continue-or-stop"]);
    expect(mobilePhoneGateQuestion(gate)).toBe(fixture.words.question);
    expect(MOBILE_PHONE_GATE_WORDS.continue).toBe(fixture.words.continue);
    expect(MOBILE_PHONE_GATE_WORDS.stop).toBe(fixture.words.stop);
    // A `$` in an id is never a replacement pattern.
    expect(mobilePhoneGateQuestion({ workflowId: "a$&b", stepName: "s$1" })).toBe("Let a$&b continue past s$1?");
    for (const [id, key] of [
      ["presentation-continue", "ANSWER_CONTINUE"],
      ["presentation-stop", "ANSWER_STOP"],
    ] as const) {
      const p = fixture[id];
      expect(p.consequence.key).toBe(key);
      expect(p.consequence.text).toBe(
        mobileConsequenceText(key, {
          runId: p.target.runId,
          workflowId: p.phoneGate.workflowId,
          stepName: p.phoneGate.stepName,
        }),
      );
      expect(MOBILE_CONSEQUENCES[key]).toContain("resumed in Orrery on your desktop");
    }
  });

  it("decodes or refuses every case, naming zod's first path", () => {
    expect(fixture.cases.length).toBeGreaterThan(0);
    for (const entry of fixture.cases) {
      const parsed = SCHEMAS[entry.schema]!.safeParse(materialize(entry));
      expect(parsed.success, entry.id).toBe(entry.decode === "accept");
      if (entry.decode === "reject") expect(parsed.error?.issues[0]?.path.join("."), entry.id).toBe(entry.path);
    }
  });
});
