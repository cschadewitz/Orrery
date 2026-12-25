/** The stand-in a dry run gives a typed step's answer (#1809): it matches the schema, or there is none. */
import { describe, expect, it } from "vitest";
import { checkStepOutput } from "@orrery/core";
import { placeholderOutput } from "../src/step-output-placeholder.js";

const object = (properties: Record<string, unknown>, more: Record<string, unknown> = {}) => ({
  type: "object",
  properties,
  required: Object.keys(properties),
  additionalProperties: false,
  ...more,
});

/** The value given for one property `x` of that schema. */
const of = (schema: unknown, more?: Record<string, unknown>): unknown =>
  placeholderOutput(object({ x: schema }, more))?.x;

describe("typed result placeholder (#1809)", () => {
  it.each([
    [{ type: "boolean" }, true],
    [{ type: "string" }, "dry-run"],
    [{ type: "string", minLength: 10 }, "dry-run dr"],
    [{ type: "string", maxLength: 3 }, "dry"],
    [{ type: "string", default: "mine", pattern: "^m" }, "mine"],
    [{ enum: [null, "b", "c"] }, "b"],
    [{ const: 4 }, 4],
    [{ type: "integer" }, 0],
    [{ type: "integer", minimum: 3 }, 3],
    [{ type: "integer", exclusiveMinimum: 3 }, 4],
    [{ type: "integer", maximum: -3 }, -3],
    [{ type: "integer", minimum: 7, multipleOf: 5 }, 10],
    [{ type: "number", exclusiveMinimum: 0, exclusiveMaximum: 1 }, 0.5],
    [{ type: "null" }, null],
    [{ type: ["null", "string"] }, "dry-run"],
    [{ anyOf: [{ type: "null" }, { type: "integer", minimum: 2 }] }, 2],
    [{ type: "array", items: { type: "boolean" } }, [true]],
    [{ type: "array", items: { type: "boolean" }, minItems: 3 }, [true, true, true]],
    [{ type: "array", items: { type: "boolean" }, maxItems: 0 }, []],
    [{ allOf: [object({ a: { const: 1 } }, { additionalProperties: true }), { required: ["a"] }] }, { a: 1 }],
  ])("%j gives %j", (schema, expected) => {
    expect(of(schema)).toEqual(expected);
  });

  it.each(["date-time", "date", "time", "duration", "email", "hostname", "ipv4", "ipv6", "uri", "uuid"])(
    "fits the format %s",
    (format) => {
      expect(of({ type: "string", format })).toEqual(expect.any(String));
    },
  );

  it("fills in optional properties, and leaves out one it cannot", () => {
    const schema = object(
      { a: { type: "string" }, b: { type: "string" }, c: { $ref: "#/$defs/never" } },
      {
        required: ["a"],
        $defs: { never: { type: "object", properties: { c: { $ref: "#/$defs/never" } }, required: ["c"] } },
      },
    );
    expect(placeholderOutput(schema)).toEqual({ a: "dry-run", b: "dry-run" });
    // An optional property whose value would not match: only what is required remains.
    expect(
      placeholderOutput(object({ a: { type: "string" }, b: { type: "string", pattern: "^z" } }, { required: ["a"] })),
    ).toEqual({
      a: "dry-run",
    });
  });

  it("follows references, ending a recursive one", () => {
    const schema = object(
      { tree: { $ref: "#/$defs/tree" } },
      {
        $defs: {
          tree: object({ name: { type: "string" }, children: { type: "array", items: { $ref: "#/$defs/tree" } } }),
        },
      },
    );
    expect(placeholderOutput(schema)).toEqual({ tree: { name: "dry-run", children: [] } });
  });

  it("gives none, promptly, for a schema it cannot satisfy or that asks for too much", () => {
    const doubling = Object.fromEntries(
      Array.from({ length: 40 }, (_, i) => [
        `d${i}`,
        i === 39 ? { type: "string" } : object({ l: { $ref: `#/$defs/d${i + 1}` }, r: { $ref: `#/$defs/d${i + 1}` } }),
      ]),
    );
    for (const schema of [
      object({ x: { type: "string", pattern: "^[0-9]+$" } }),
      object({ x: { type: "string", minLength: 1_000_000_000 } }),
      object({ x: { type: "array", items: { type: "string" }, minItems: 1_000_000_000 } }),
      object({ x: { type: "integer", minimum: 5, maximum: 4 } }),
      object({ x: { $ref: "#/$defs/loop" } }, { $defs: { loop: object({ x: { $ref: "#/$defs/loop" } }) } }),
      object({ x: { $ref: "#/$defs/d0" } }, { $defs: doubling }),
    ])
      expect(placeholderOutput(schema)).toBeUndefined();
  });

  it("always passes the check a live answer gets", () => {
    const schema = object({
      verdict: { type: "string", enum: ["approve", "reject"] },
      score: { type: "number", minimum: 0.5, maximum: 0.9 },
      notes: { type: "array", items: object({ file: { type: "string" }, line: { type: ["integer", "null"] } }) },
    });
    expect(checkStepOutput(schema, JSON.stringify(placeholderOutput(schema)))).toHaveProperty("value");
  });
});
