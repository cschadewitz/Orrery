# Test vectors

A vector is one input and what the TypeScript answers for it. Rust tests read the answers from this
folder, so they need no Node, and compare them as text. Use vectors wherever bytes or wording must
match: hashes, canonical JSON, store files, rendered templates, schedules, error messages, YAML.

## Record

1. Write a recorder, `rust/vectors/<area>/<name>.rec.mjs`. It exports groups. Each group has a `run`
   function, which calls the TypeScript, and its cases.

   ```js
   // rust/vectors/core/templates.rec.mjs
   import { renderTemplate } from "../../../packages/core/src/template/render.js"; // any file, `.js` for `.ts`
   import { sha256 } from "@orrery/core"; // or a package

   export default {
     render: {
       run: ({ body, context }) => renderTemplate(body, context),
       cases: [{ name: "one variable", input: { body: "Hi {{ name }}", context: { name: "Ada" } } }],
     },
     hash: {
       run: sha256,
       // Or make cases up. `random` gives the same numbers on every run.
       *cases({ random }) {
         for (let i = 0; i < 100; i++) yield { input: "x".repeat(Math.floor(random() * 50)) };
       },
     },
   };
   ```

2. Record it, and commit the recorder with the files it wrote (`<name>.<group>.jsonl`, a case a line):

   ```sh
   node --import tsx rust/tools/vectors.mjs record core/templates
   ```

`run` may be async. What it throws is recorded too, with its code, message and details. A case without
a `name` is called by its number. Everything runs twice, and a difference fails, so pass a fixed clock
and fixed ids to code that takes them.

Values JSON cannot hold (`undefined`, `NaN`, `-0`, bytes, dates, maps, sets, bigints) are written as
objects with a `$` key. `rust/tools/vectors/codec.mjs` lists them. A property that holds `undefined` is
left out, as `JSON.stringify` does.

The TypeScript tests hold many cases already. `node rust/tools/capture.mjs core/templates <test file> …`
runs them and keeps what they pass to the functions that the recorder names in `export const capture`; the
top of `capture.mjs` shows such a recorder.

## Test

Add `orrery-vectors.workspace = true` to the crate's `[dev-dependencies]`.

```rust
use orrery_vectors::Answer;

#[test]
fn renders_as_typescript_does() {
    orrery_vectors::load("core/templates.render").check(|case| {
        // `case.input` is the JSON text; `case.input::<T>()` reads it with serde.
        let input: RenderInput = case.input();
        match render_template(&input.body, &input.context) {
            Ok(text) => Answer::json(&text),
            Err(e) => Answer::error(Some(e.code()), &e.message, None),
        }
    });
}
```

`check` compares text, so key order and number format count. Build the answer for anything but plain
text with `Answer::Output(orrery_js::json::stringify(…))`. `check_values` compares values instead; use
it only for something that never reaches the wire, the disk or a hash.

The files here are recorded on Linux. Where an answer holds a path, TypeScript itself answers otherwise on
Windows, so such a test begins with `if !orrery_vectors::recorded_here("<area>/<name>") { return; }`: on
Windows it says that it was skipped, unless the recorder has run in that tree first.

## Ask live

A fuzzing test can ask the recorder's `run` functions while it runs. Such a group may leave out `cases`.

```rust
let Some(mut oracle) = orrery_vectors::Oracle::start("core/templates") else { return };
oracle.check("render", &input_json, &answer);
```

It needs Node 24 on `PATH` (or `ORRERY_ORACLE_NODE`), `pnpm install`, and `ORRERY_ORACLE=1`. Without
the variable the test says it was skipped.

## Keep up

`node --import tsx rust/tools/vectors.mjs check` records everything again and fails if a file here is
out of date. Run it after a merge from `main`: a difference is a change in the TypeScript that the Rust
has to follow.
