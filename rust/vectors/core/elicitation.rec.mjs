// Forms that a person is asked to fill in, and their answers, from packages/core/src/model/elicitation.ts.
import {
  elicitationForm,
  elicitationOf,
  encodeElicitationAnswer,
  parseElicitationAnswer,
} from "../../../packages/core/src/model/elicitation.js";

const long = (n) => "x".repeat(n);
const times = (n, make) => Array.from({ length: n }, (_, i) => make(i));
const field = (schema) => ({ type: "object", properties: { k: schema } });

const every = elicitationForm("Question?", {
  type: "object",
  properties: {
    pick: { type: "string", oneOf: [{ const: "a", title: "A" }, { const: "b" }] },
    named: { type: "string", enum: ["x", "y"], enumNames: ["Ex", "Why"] },
    many: {
      type: "array",
      items: { anyOf: [{ const: "p" }, { const: "q" }, { const: "r" }] },
      minItems: 1,
      maxItems: 2,
    },
    words: { type: "string", minLength: 2, maxLength: 5 },
    7: { type: "string", format: "email" },
    count: { type: "integer", minimum: 1, maximum: 3 },
    ratio: { type: "number", minimum: -0.5, maximum: 1e21 },
    ok: { type: "boolean", default: true },
  },
  required: ["pick", "many"],
}).form;
const formats = elicitationForm("Formats", {
  properties: Object.fromEntries(
    ["email", "uri", "date", "date-time"].map((format) => [format, { type: "string", format }]),
  ),
}).form;

const texts = [
  "",
  "a@b",
  "a b@c",
  "a@b@c",
  "é@ü",
  "http://x",
  "HTTP://EXAMPLE.com:80/a b",
  "http://[::1]/",
  "http://a:99999/",
  "mailto:x",
  "x:",
  "1x:y",
  "urn:isbn:1",
  "http://",
  "http:x",
  "file:///C:/x",
  "https://exa mple",
  "https://%zz/",
  "data:,x\ny",
  "2026-02-28",
  "2026-02-29",
  "2024-02-29",
  "2026-13-01",
  "2026-00-10",
  "2026-01-00",
  "2026-01-32",
  "0000-01-01",
  "0050-01-01",
  "0100-01-01",
  "9999-12-31",
  "2026-1-1",
  "２０２６-01-01",
  "2026-11-27T18:00:00Z",
  "2026-11-27t18:00:00z",
  "2026-11-27T24:00:00Z",
  "2026-11-27T25:00:00Z",
  "2026-11-27T18:60:00Z",
  "2026-11-27T18:00:60Z",
  "2026-11-27T18:00:00.123456789Z",
  "2026-11-27T18:00:00+05:30",
  "2026-11-27T18:00:00+99:99",
  "2026-11-27T18:00:00+24:00",
  "2026-11-27T18:00:00",
  "2026-02-30T18:00:00Z",
  "2026-11-27 18:00",
  "2026-11-27T18:00:00t",
];

const values = [
  "a",
  "x",
  "p",
  "",
  "ab",
  "abcdef",
  "\u{1f600}\u{1f600}",
  long(4001),
  0,
  1,
  1.5,
  2,
  9,
  -0.5,
  -1,
  1e22,
  true,
  false,
  null,
  [],
  ["p"],
  ["p", "p"],
  ["p", "q", "r"],
  ["z"],
  ["p", 1],
  {},
  { a: 1 },
];

export default {
  form: {
    run: ({ message, schema }) => elicitationForm(message ?? "Q", schema),
    *cases({ random }) {
      const schemas = {
        "every kind": {
          type: "object",
          $schema: "s",
          title: "t",
          description: "d",
          additionalProperties: false,
          required: ["b", "10"],
          properties: {
            b: {
              type: "string",
              title: "B",
              description: "bee",
              default: "x",
              minLength: 0,
              maxLength: 9,
              format: "uri",
            },
            10: {
              type: "string",
              oneOf: [{ const: "a", title: 1, description: "why", _meta: {} }, { const: "" }],
              default: "nope",
            },
            2: { type: "string", enum: ["x", "y", "z"], enumNames: ["Ex", 5], default: 3 },
            m: {
              type: "array",
              items: { type: "string", enum: ["x"] },
              minItems: 0,
              maxItems: 1,
              uniqueItems: true,
              default: ["x", 1, "q"],
            },
            n: { type: "number", minimum: -1.5, maximum: 2, default: 1 },
            i: { type: "integer", default: 1.5 },
            t: { type: "boolean", default: "yes" },
          },
        },
        "no schema": undefined,
        null: null,
        "a list": [],
        "a string type": { type: "string" },
        "a null type": { type: null, properties: { k: { type: "string" } } },
        "no properties": { type: "object" },
        "empty properties": { properties: {} },
        "own keyword": { properties: { k: { type: "string" } }, minProperties: 1 },
        additional: { properties: { k: { type: "string" } }, additionalProperties: true },
        "additional null": { properties: { k: { type: "string" } }, additionalProperties: null },
        "required null": { properties: { k: { type: "string" } }, required: null },
        "required missing": { properties: { k: { type: "string" } }, required: ["k", "x"] },
        "required number": { properties: { k: { type: "string" } }, required: [1] },
        "required twice": { properties: { k: { type: "string" } }, required: ["k", "k"] },
        "21 fields": { properties: Object.fromEntries(times(21, (i) => [`f${i}`, { type: "string" }])) },
        "empty key": { properties: { "": { type: "string" } } },
        "a key of 200": { properties: { [long(200)]: { type: "string" } } },
        "a key of 201": { properties: { [long(201)]: { type: "string" } } },
        "long title and default": field({ type: "string", title: long(2001), default: long(9000) }),
        "51 options": field({ type: "string", enum: times(51, String) }),
        "50 options": field({ type: "string", enum: times(50, String) }),
        "no options": field({ type: "string", enum: [] }),
        "no list options": field({ type: "array", items: { enum: [] } }),
        "long option": field({ type: "string", oneOf: [{ const: long(2001), description: long(2001) }] }),
        "long option label": field({ type: "string", enum: ["a"], enumNames: [long(2001)] }),
        "long list option": field({ type: "array", items: { enum: ["a", long(2001)] } }),
        "unsafe bounds": field({ type: "string", minLength: 1e300 }),
        "unsafe items": field({ type: "array", items: { enum: ["a"] }, maxItems: 9007199254740992 }),
        "largest safe": field({ type: "string", minLength: 9007199254740991 }),
        "two bad fields": { properties: { a: { type: "string", title: long(2001) }, [long(201)]: { type: "string" } } },
        "a reserved name": JSON.parse('{"properties":{"__proto__":{"type":"string"}}}'),
        "a reserved method": { properties: { valueOf: { type: "string" } } },
        "a field that is no schema": { properties: { k: null } },
        "a field that is a list": { properties: { k: [] } },
        "secret codex": field({ type: "string", _meta: { codex: { isSecret: true } } }),
        "meta list": field({ type: "string", _meta: [] }),
        password: field({ type: "string", format: "password" }),
        "write only": field({ type: "nothing", writeOnly: true }),
        "write only no": field({ type: "string", writeOnly: false }),
        "format number": field({ type: "string", format: 1 }),
        "format null": field({ type: "string", format: null }),
        "choice with a format": field({ type: "string", enum: ["a"], format: "email" }),
        "null bound": field({ type: "number", minimum: null }),
        "text bound": field({ type: "number", maximum: "3" }),
        "items list": field({ type: "array", items: [] }),
        "enum of numbers": field({ type: "string", enum: [1] }),
        "enumNames null": field({ type: "string", enum: ["a"], enumNames: null }),
        "enum null": field({ type: "string", enum: null }),
        "type list": field({ type: ["string", "null"] }),
        surrogates: field({ type: "string", title: "\ud83d", default: "\udc00" }),
      };
      for (const [name, schema] of Object.entries(schemas))
        yield { name, input: schema === undefined ? {} : { schema } };
      yield {
        name: "a message of 8000 emoji",
        input: { message: "\u{1f600}".repeat(8000), schema: field({ type: "string" }) },
      };
      yield {
        name: "a message of 8001",
        input: { message: long(8001), schema: { properties: { [long(201)]: { type: "string" } } } },
      };
      const pick = (list) => list[Math.floor(random() * list.length)];
      const keys = {
        type: ["string", "number", "integer", "boolean", "array", "string", "array", "object"],
        title: ["T", 1],
        description: ["D"],
        default: ["x", 1, 1.5, true, ["x"], [1]],
        _meta: [{}, { codex: { isSecret: false } }],
        writeOnly: [true, false],
        oneOf: [[{ const: "a" }], [{ const: 1 }], "x", [{ const: "a", x: 1 }]],
        anyOf: [[{ const: "a", title: "A" }]],
        enum: [["a", "b"], ["a", "a"], [1]],
        enumNames: [["A"], "x"],
        minLength: [0, 1, -1, 1.5, 3],
        maxLength: [4],
        format: ["email", "date", "ipv4"],
        minimum: [0, 1.5, "1"],
        maximum: [2],
        minItems: [0, 1, -2],
        maxItems: [1, null],
        uniqueItems: [true],
        items: [
          { enum: ["a", "b"] },
          { type: "string" },
          { type: "number", enum: ["a"] },
          { anyOf: [{ const: "a" }], enum: ["b"] },
          { oneOf: [{ const: "q" }], pattern: "x" },
          "x",
        ],
        pattern: ["^a"],
      };
      for (let i = 0; i < 400; i++) {
        const schema = { type: pick(keys.type) };
        const own = {
          string: ["oneOf", "anyOf", "enum", "enumNames", "minLength", "maxLength", "format"],
          number: ["minimum", "maximum"],
          integer: ["minimum", "maximum"],
          boolean: [],
          array: ["items", "minItems", "maxItems", "uniqueItems"],
          object: [],
        }[schema.type];
        if (schema.type === "array" && random() < 0.8) schema.items = pick(keys.items);
        for (const key of own) if (random() < 0.25) schema[key] = pick(keys[key]);
        for (const key of ["title", "description", "default", "_meta"])
          if (random() < 0.3) schema[key] = pick(keys[key]);
        if (random() < 0.05) schema.writeOnly = pick(keys.writeOnly);
        if (random() < 0.05) schema.pattern = "^a";
        yield { input: { schema: { ...field(schema), ...(random() < 0.5 ? { required: ["k"] } : {}) } } };
      }
    },
  },
  of: {
    run: (context) => elicitationOf(context) ?? null,
    cases: [
      ["a form", { elicitation: every }],
      ["none", {}],
      ["an unknown key", { elicitation: { ...every, x: 1 } }],
      [
        "an unknown key in a field",
        { elicitation: { message: "m", fields: [{ key: "k", kind: "text", required: true, options: [] }] } },
      ],
      [
        "an unknown key in an option",
        {
          elicitation: {
            message: "m",
            fields: [{ key: "k", kind: "choice", required: true, options: [{ value: "a", label: "a", x: 1 }] }],
          },
        },
      ],
      ["no fields", { elicitation: { message: "m", fields: [] } }],
      [
        "the same key twice",
        { elicitation: { message: "m", fields: [1, 2].map(() => ({ key: "k", kind: "text", required: true })) } },
      ],
      [
        "a reserved key",
        { elicitation: { message: "m", fields: [{ key: "toString", kind: "text", required: true }] } },
      ],
      ["no kind", { elicitation: { message: "m", fields: [{ key: "k", required: true }] } }],
      [
        "a fractional bound",
        { elicitation: { message: "m", fields: [{ key: "k", kind: "text", required: true, maxLength: 1.5 }] } },
      ],
      [
        "a negative bound",
        {
          elicitation: {
            message: "m",
            fields: [{ key: "k", kind: "multi", required: true, options: [{ value: "a", label: "a" }], minItems: -1 }],
          },
        },
      ],
      [
        "a null default",
        { elicitation: { message: "m", fields: [{ key: "k", kind: "text", required: true, default: null }] } },
      ],
      ["a string", { elicitation: "x" }],
      [
        "keys in another order",
        {
          elicitation: {
            fields: [{ kind: "number", integer: false, required: false, key: "k", maximum: 2, title: "T" }],
            message: "m",
          },
        },
      ],
    ].map(([name, input]) => ({ name, input })),
  },
  answer: {
    run: ({ form, answer }) => {
      const parsed = parseElicitationAnswer(form === "formats" ? formats : every, answer);
      return {
        parsed: { ...parsed, ...(parsed.content ? { content: { ...parsed.content } } : {}) },
        encoded: encodeElicitationAnswer(parsed),
      };
    },
    *cases() {
      const whole = [
        "",
        "Postgres",
        "null",
        "[]",
        '"x"',
        "{}",
        '{"action":"cancel"}',
        '{"action":"decline"}',
        '{"action":"decline","content":{}}',
        '{"action":"accept"}',
        '{"action":"accept","content":null}',
        '{"action":"accept","content":[]}',
        '{"action":"accept","content":{},"x":1}',
        '{"action":"accept","content":{"pick":"a","many":["p"],"other":1}}',
        '{"action":"accept","content":{"pick":"a","many":["p"],"__proto__":1}}',
        '{"action":"decline","action":"accept","content":{"many":["p"],"pick":"a"}}',
        ' {"action":"decline"}\n',
        long(65537),
      ];
      for (const answer of whole) yield { name: answer.slice(0, 60), input: { answer } };
      for (const key of ["pick", "named", "many", "words", "7", "count", "ratio", "ok"])
        for (const value of values)
          yield {
            input: { answer: JSON.stringify({ action: "accept", content: { pick: "a", many: ["p"], [key]: value } }) },
          };
      for (const key of ["email", "uri", "date", "date-time"])
        for (const text of texts)
          yield { input: { form: "formats", answer: JSON.stringify({ action: "accept", content: { [key]: text } }) } };
    },
  },
};
