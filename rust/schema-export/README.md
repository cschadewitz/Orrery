# Rust types from the TypeScript schemas

`node rust/schema-export/main.mjs` bundles the TypeScript packages, looks at every Zod schema and exported
constant in them, and writes Rust into `crates/*/src/generated/`. `--check` fails when the files on disk are
out of date. Nothing in `generated/` is edited by hand.

- `load.mjs` bundles and runs the sources, and records where each refinement function is.
- `names.mjs` makes Rust names, and reads from the syntax tree which type each schema has.
- `types.mjs` decides the Rust type of each schema.
- `rust.mjs` writes it.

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
