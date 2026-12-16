- **engine:** Hooks have an envelope builder (#1936, tracking #1950): `buildHookEnvelope` turns a
  lifecycle event into the exact bytes a hook receives, as canonical JSON checked against the
  version 1 envelope schema. Every string from the run passes the run's own secret redaction,
  paths are workspace-relative (`<outside>` outside it unless `payload: full`), prompts and tool
  output go as the length and digest of their redacted text, computed by the builder, unless
  `payload: full`, and text fields are cut to the run log's bound. A length and digest that come
  without their text are never passed on: optional content is left out and listed in
  `limits.truncated`, required content is refused. `artifact.recorded`'s store digest, taken before
  delivery redaction, is never sent. An envelope over 64 KiB (1 MiB with `payload: full`) has
  values left out whole, never cut mid-value, and every cut is listed in `limits.truncated`.
  Nothing calls it yet.
