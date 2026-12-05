# Structured configuration form

The Config surface's settings form. It is the only way the app edits `orrery.config.yaml`
outside Edit YAML: `ConfigurationStudioSurface` mounts it for every connected daemon, and
the older flat form it replaced was removed in #1367.

## What each part does

- `StructuredForm` draws the daemon's recursive `FieldShape` (from `config.get`'s
  `formSchema`) over a drawing-only projected value, with authorized path errors, an
  edit-access function, stable array row keys and an ordered `onEdit` batch. It emits
  typed path segments, never flattened arbitrary record keys. Unknown fields survive the
  projection. Unsupported metadata and sensitive nodes stay unavailable; collection
  creation never fills child defaults. Union switches review known field removals and keep
  common and extension fields. Only discriminated object unions are supported.
- `projectEdits` (`collection-model.ts`) is a display projection only; never serialize it
  as configuration.
- `StructuredEditorSession` (`editor-session.ts`) holds edits apart from the document,
  captures target, revision and sequence, validates through `config.set`, keeps the
  validated private bytes and saves exactly those reviewed bytes. Save and the
  generation-guarded Apply are separate. Stale and ambiguous writes freeze the draft;
  `reconcile` invalidates review and never retargets a draft to another workspace,
  instance or epoch. `snapshot().edits` and `candidate()` are private editor state: do not
  log or persist them. Only `snapshot().changes` goes to `ChangePreview`.
- `presentation.ts` says how each key is shown: its label, help, tier (default, advanced or
  hidden) and group, keyed by schema spelling (`[]` for array items, `*` for record values,
  union branches dropped).

## Where presentation comes from (#1367)

The daemon sends each field's `presentation` (label, tier, group, help) on the form schema,
from the shared table in `packages/protocol/src/config-presentation.ts`, so every client
draws the same settings. The app takes the daemon's values where they are present, and falls
back to the same table for a daemon from before protocol 2.35. Two drawing hints are not
sent: which custom control draws a key (`control`, the app's own) and where a key is drawn
with the rest of its group (`drawnIn`, read from the shared table).

A new configuration key needs an entry in the protocol table:
`configuration-studio-presentation.test.ts` fails until it has one.
