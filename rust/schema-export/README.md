# Rust types from the TypeScript schemas

`node rust/schema-export/main.mjs` bundles the TypeScript packages, looks at every Zod schema and exported
constant in them, and writes Rust into `crates/*/src/generated/`. `--check` fails when the files on disk are
out of date. Nothing in `generated/` is edited by hand.

- `load.mjs` bundles and runs the sources, and records where each refinement function is.
- `names.mjs` makes Rust names, and reads from the syntax tree which type each schema has.
- `types.mjs` decides the Rust type of each schema.
- `rust.mjs` writes it.
- `describe.mjs` writes each schema as data for the validation runtime, `orrery-schema`.
- `crates.mjs` says which crate a file belongs to. `samples.mjs` and `vectors.mjs` make values for the tests.

One TypeScript file is one module: `packages/core/src/model/run.ts` is `orrery_model::generated::model_run`.
Everything the TypeScript exports is also at the crate's root: `orrery_model::Run`. Core's schemas are all in
`orrery-model` and the protocol's in `orrery-protocol`. Another file's are in the crate `port-map/crates.txt`
gives it.

## The rules

| TypeScript | Rust |
| --- | --- |
| `RunSchema`, `type Run = z.infer<…>` | `Run` (the type's name, or the schema's without `Schema`) |
| an object in a field | a struct named parent + field: `RunCreatedParent`. A list's items too: no singular |
| `HOOK_PAYLOAD_SCHEMAS["run.admit"]` | `HookPayloadRunAdmit` |
| `.int()`, another number | `i64`, `f64` |
| `z.unknown()` | `Value` |
| `z.record(k, v)` | `IndexMap<String, V>`, or with the key's enum as the key |
| `x?: T` | `Option<T>`, left out when `None` |
| `x: T \| null` | `Option<T>`, written as `null` |
| `x?: T \| null` | `Option<Option<T>>` |
| `x?: true` | `bool`, left out when `false` |
| `x: "one"`, `version: 1` | no field. It is written in its place, and is a constant of the struct: `AgentNode::TYPE` |
| `z.enum([…])` | an enum with `ALL`, `as_str()`, `parse(&str) -> Option`, `Display`, `Hash`, `Ord`. `pr-not-open` is `PrNotOpen`, `CHANGES_REQUESTED` is `ChangesRequested`, `*` is `All` |
| two enums made from one list constant | one Rust enum |
| a union with a tag | `enum NodeDef { Agent(AgentNode), … }`, a struct for each variant. A variant without a name of its own is union + tag: `PeerEventMessageAdmitted`. `r#type()` (the tag's name) is the tag, and each field that every variant has is a method |
| an event union: only the tag and `payload` differ | see below |
| another union | an enum with a variant for each option: `String(String)`, `List(Vec<…>)`, or the option's own name or first field |
| `.strict()`, `.refine()`, `.describe()` | the same type |
| `z.looseObject`, `.catchall()` | the field `extra` has the other keys |
| `export const X = 5`, `"…"`, `["…"]`, a regular expression, `{ a: 1, b: 2 }` | `X: i64`, `&str`, `&[&str]`, `RegExp`, a struct |

Every struct derives `Clone`, `Debug`, `PartialEq`, `Serialize`, `Deserialize`, and `Eq` unless a float is in it.
`X::new(…)` takes the fields that have no default, in order, so `X { reason, ..X::new(id, at) }` works.
A struct with no such field has `Default` instead.

### Events

`OrreryEvent`, `PlanEvent`, `MemoryEvent`, `CoordinatorEvent` and `UiViewEvent` are one struct each:

```rust
pub struct OrreryEvent { id, seq, run_id, at, payload: OrreryEventPayload, execution_payload_ref, journal }
pub enum OrreryEventPayload { RunCreated(RunCreated), HumanAnswered(HumanAnswered), … }
pub enum OrreryEventType { RunCreated, … }              // as_str() is "run.created"
pub struct OrreryEventInput { run_id, payload, … }      // no id, seq, at
```

`event.event_type()`, `OrreryEventInput::new(run_id, RunPaused { … })`, `input.into_event(id, seq, at)`.
Only `OrreryEvent`'s payload structs stand alone. The others have the event's name first: `PlanEventPlanCreated`.
`PeerEvent`, `LifecycleEvent` and `EvalEvent` have no `payload` in common, so they are ordinary unions with a tag.

### Reading

A type reads a value that its schema has accepted: `orrery_js::json::from_value`. That does not run the
schema's checks. For input, parse with the schema first.

## The schemas

Each schema is a static beside its type, with Zod's behaviour: the same result, the same issues in the same
order, the same messages.

```rust
use orrery_model::{RUN_SCHEMA, Run};
use orrery_schema::Parse as _;

let value: Value = RUN_SCHEMA.safe_parse(&input)?;      // Result<Value, ZodError>, defaults filled in
let run: Run = Run::parse(&input)?;                     // checked, then read as the type
let run: Run = RUN_SCHEMA.read(&input)?;                // the same, for any type
let fits: bool = RUN_SCHEMA.accepts(&input);            // safeParse(…).success
let value = RUN_SCHEMA.parse(&input)?;                  // the error is an OrreryError that holds the ZodError
```

| TypeScript | Rust |
| --- | --- |
| `RunSchema` | `RUN_SCHEMA` |
| `HOOK_DECISION_SCHEMAS[event]` | `HOOK_DECISION_SCHEMAS.get(event.as_str())` |
| `OperatorMutationContracts[method].params` | `OPERATOR_MUTATION_CONTRACTS.get("operator.admitRun/params")` |
| a schema that is not exported | in its module: `orrery_model::generated::model_run::X_SCHEMA` |
| a schema by its name | `orrery_model::generated::GRAPH.find("RunSchema")` |
| `error.issues`, `error.message` | `error.issues` (`path`, `message`, `code()`), `error.to_string()` |
| `z.prettifyError(error)`, `error.flatten()` | `error.prettify()`, `error.flatten()` |
| `schema.shape.x`, `"x" in schema.shape` | `schema.field("x")`, `schema.has_field("x")` |
| `schema.omit({ x: true })`, `schema.extend({ x })` | `schema.omit(&["x"])`, `schema.extend("x", x)` |
| `z.toJSONSchema(schema, { io: "input", unrepresentable: "any" })` | `schema.to_json_schema(Io::Input)`, key for key the same |

A `Schema` is a cheap handle: clone it into a table. `schema.node()` is what the schema says, for code that
describes one: its kind, fields in order, checks, description, default.

`schemas.jsonl` has a crate's schemas as data, and `orrery-schema` runs it. `describe.mjs` says how it is made.

### The functions a schema calls

The body of a `refine`, `superRefine`, `transform`, `preprocess` or `error` is Rust that a person writes, in the
module of the TypeScript file. Each crate's `refinements.rs` lists them with their names and the hash of the
TypeScript:

```rust
Function::is("core/src/model/secrets.ts#fileSource", "…", |path| …),            // fn(&Value) -> bool
Function::issues("core/src/hooks/scope.ts#hookListSchema", "…", |hooks, ctx| …), // ctx.add_issue(path![index, "id"], "…")
```

A value reaches it after the schema's own parts: with defaults, without unknown keys. The crate's test
`every_function_of_a_schema_is_written` prints the names that are missing, or whose TypeScript has changed, and
fails. Until a function is there, its schema refuses every value and the message names the function.

- Where a schema has several, the names are numbered from the last in the file to the first: with three,
  `X.3` is the first. Tell them apart by the hash, or by the path and message beside the name in `schemas.jsonl`.
- `orrery_schema::fields` reads a value's fields as JavaScript does: `text(value, "id")`, `is_true(value, "off")`.
- A function also runs when a part of the value is wrong in a way that lets Zod go on: too long, or not the
  pattern. It must not trust those. Where the TypeScript would throw there, the Rust says nothing.
- A schema that a function makes for its caller is not a constant. `MADE` in `load.mjs` lists the calls whose
  result becomes a table, such as `HOOK_LIST_SCHEMAS`.
- A file that `port-map/unreached.txt` lists whole has no Rust, unless it is in core or the protocol.

### Tests

`vectors.mjs` makes random values for every schema and writes what Zod makes of them. In the repository are:

```sh
cd rust/vectors
node ../schema-export/vectors.mjs schema --stub --digest --each 2 --seed 7            # each schema, with stand-ins for the functions
node ../schema-export/vectors.mjs schema-functions --each 4 --seed 7 --longest 3000   # with the functions
node ../schema-export/vectors.mjs json-schema --json-schema --digest                  # z.toJSONSchema
```

Write them again when a schema has changed: they name schemas by their line in `schemas.jsonl`. For more values,
name another folder:

```sh
node rust/schema-export/vectors.mjs /tmp/v --stub --each 24 --seed 3
ORRERY_SCHEMA_VECTORS=/tmp/v cargo test -p orrery-schema --test zod
node rust/schema-export/vectors.mjs /tmp/f --each 60 --seed 3 --longest 200000
ORRERY_SCHEMA_FUNCTION_VECTORS=/tmp/f cargo test -p orrery-model --lib generated
```

With `ORRERY_SCHEMA_VECTORS` set, a node type of orrery-model can fail on `hooks: [""]`: only the schema of a whole
workflow looks into a node's hooks. Read a node from a workflow that its schema accepted, and that cannot happen.

`json-schema-vectors.mjs` does the same for `z.fromJSONSchema`, with random JSON Schema:

```sh
node rust/schema-export/json-schema-vectors.mjs rust/vectors/written-schemas.jsonl --digest --count 700 --seed 7
node rust/schema-export/json-schema-vectors.mjs /tmp/w.jsonl --count 4000 --seed 3
ORRERY_WRITTEN_SCHEMA_VECTORS=/tmp/w.jsonl cargo test -p orrery-schema --test from_json_schema
```
