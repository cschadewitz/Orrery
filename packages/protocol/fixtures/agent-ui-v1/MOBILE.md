# Agent-designed views on a phone: handoff note

This note is for whoever builds a view renderer in the mobile companions (#472, #473), and for
whoever adds a view packet to the mobile contract. It says which components and data sources
of view spec v1 a phone can draw from the generated design tokens, which fields a device
projection would have to withhold, and what a phone does with a component it cannot draw.

Nothing here is built. There is no mobile code for views, no `mobile.*` method that carries
one, and no decision that there will be. The tracking issue (#1963) reserves protocol minor
2.147 for a mobile packet and files nothing for it.

It was written against two things, and should be read again when either moves:

- View spec 1.1 on `feature/agent-ui`: the catalogs in `packages/protocol/src/agent-ui-catalog.ts`
  and the fixtures in this folder. [docs/AGENT-UI.md](../../../../docs/AGENT-UI.md) has the
  generated tables.
- The mobile read contract v1 on `feature/mobile-companion` at `dfdf776`
  (`packages/protocol/src/mobile.ts`, `packages/protocol/fixtures/mobile-v1/README.md`, pull
  request #1910), its daemon facade (`packages/daemon/src/mobile-facade.ts`) and its token
  generator (`packages/design/build-swift-tokens.js`). None of those files is on this branch.

A test (`packages/protocol/test/agent-ui-docs.test.ts`) holds the two tables below to the
catalogs: every kind and every source has a row, and a field named in the third column of the
sources table is one its source declares. The judgements in the rows are a person's.

## What a phone has to draw with

The Swift token file is generated from the same `tokens.json` and `semantics.json` as the
desktop's CSS. It carries:

- every colour token, in both themes;
- spacing and radius, in points;
- the type styles, as family, weight and the Dynamic Type style each scales with;
- the word and glyph of the eight run statuses, the connection states, the state views and
  the object kinds.

It does not carry the size tokens (the desktop's pixel sizes), agent health (`agentHealth`),
schedule classes (`scheduleClass`), work item statuses or the dependency kinds and states.
`feature/mobile-companion-android` has no token generator as fetched for this note.

## The rule for what a phone cannot draw

**A component a phone cannot draw becomes one "open on desktop" row, and the rest of the view
is drawn.** It is never guessed at, and never dropped without a trace.

This is the rule the two contracts already share:

- The view validator, asked as a reader (`newerMinor: "placeholder"`), replaces a node of a
  kind it does not know with a `$placeholder` node that holds the node's id and the kind's
  name, and none of its props or children. The desktop draws that as a placeholder
  (`newer/next-minor-unknown-kind-and-source.json` in this folder is the fixture).
- The mobile contract keeps an attention item whose `source` it does not know as a generic
  row that can only say "open on desktop", and leaves the other items untouched.

A phone applies it more widely than the desktop does: to a `$placeholder`, and to any kind in
the table below marked "open on desktop". The row is the phone's own fixed sentence. It may
show the kind's name, which the validator holds to a short lower-case identifier, and nothing
else from the node.

Three cases are not a row but the whole view: a spec whose `spec.major` the phone does not
read, a spec that does not validate, and a view over the limits. Each is one fixed state that
shows nothing from the spec, as on the desktop.

A cell works the same way. `readUiCell` answers nothing for a field type a reader does not
know, and a phone draws nothing for a field type it has no tokens for.

## Components

| Kind | On a phone | Why |
| --- | --- | --- |
| `stack` | Draw | Spacing tokens. |
| `grid` | Draw, as one column | The catalog says a grid's columns collapse when the view is narrow. The width at which they do (`view-col-min`) is a size token, which the phone does not get. |
| `section` | Draw | A type style and spacing. |
| `note` | Draw | A type style. The text is inert: never markup, never a link. It is labelled as the author's, as on the desktop. |
| `stat` | Draw | A count and its noun in type styles. |
| `status-counts` | Draw | Each run status has its glyph, word and colour in the generated tokens. The desktop's proportion bar is `mark-bar` thick, a size token; a phone prints the counts and needs its own value to draw a bar. |
| `bar-list` | Draw | `data-bar` and `data-track` are colour tokens, so the generator emits them once it runs over this branch's `tokens.json`. The bar's thickness (`mark-bar`) is a size token. Every count is printed, so the row reads without the bar. |
| `table` | Draw, as rows | Cells of type `id`, `status`, `time`, `duration`, `count`, `machine` and `text` draw from generated tokens. A `health` or `schedule` cell does not: those words and glyphs are not generated for the phone. An `id` of kind `plan`, `agent` or `workflow` has no object-kind glyph in `semantics.json`. A table of eight columns does not fit a phone's width; how it is laid out is not designed. |
| `list` | Draw | As `table`. Its `status` slot may hold a `health` or `schedule` field, which a phone cannot draw yet. |
| `key-value` | Draw | Type styles; cells as `table`. |
| `timeline` | Open on desktop | Its segments use the run status colours, which are generated. The bar itself is drawn with desktop size tokens and has no phone design. |
| `workflow-graph` | Open on desktop | It is drawn with the desktop's graph canvas. There are no generated tokens for a canvas, and no phone design. |
| `dependency-graph` | Open on desktop | As `workflow-graph`. The dependency kinds and states are not generated for the phone either. |

A row on the desktop links to its own object, from a typed id the daemon returned. What a row
opens on a phone is not decided here. A view has no other control on either.

## Data sources

A device does not call `ui.data.query`. A device credential holds `mobile.read`, not the view
grants, and the mobile facade forwards no desktop method: it builds each packet field by field
and validates it with the contract's own schema, which drops anything the contract does not
name. So a view's data would reach a phone only through a new projection, written the same
way. This table is the starting point for it.

The facade's rule is that a phone is never sent launch variables, prompts, configuration,
agent output, tool arguments, paths, host names, a gate's question, options or answer, work
item and request titles, or error text. A run's title on a phone is its workflow id, and an
attention item's summary is one fixed sentence per source. View sources already read none of
the first five. The third column lists the fields that fall under the rest of that rule, or
that are text of the same kind.

For an `id` field, "the name" means the `name` beside the id. The id itself may be sent.

| Source | Projection | Withhold | Notes |
| --- | --- | --- | --- |
| `runs.list` | Redact | The name of `run` and of `workItem` | A run's name is its work item's title when it has one, else its request's title. Send the workflow id as the title, as `mobile.runs` does. `errorCode`, `agentId` and `waitingOn` are machine words with no counterpart in the mobile run packet: decide each. |
| `runs.countByStatus` | Send | None | Counts by status. |
| `runs.countByWorkflow` | Send | None | Counts by workflow id, which the mobile run packet already carries. |
| `run.steps` | Send | None | Step id, node id and status are in the mobile run packet. `agentId`, `attempt`, `startedAt` and `durationMs` are not: decide each. |
| `inputs.list` | Redact | `question`, and the name of `run` | A gate's question is never sent. The mobile contract says one fixed sentence per source instead. |
| `agents.list` | Omit | `host`, and `agent`, `kind`, `defaultModel` | `host` is a host name. The rest is read from the agents in configuration, which a phone is not sent. `health` alone has nothing to hang on, and no generated tokens. |
| `agents.sessionSlots` | Redact | `max` | `inUse` and `queued` are counts of what is happening. `max` is a configured cap. |
| `claims.list` | Redact | The name of `workItem` and of `run` | Work item titles are never sent. |
| `plans.list` | Redact | The name of `plan` | A plan's title is not named by the facade's rule. It is text of the same kind as a request's title, so withhold it until the contract's owner decides. |
| `plan.items` | Redact | The name of `item` | A work item's title. `slug` is the item's key; decide whether it is sent in its place. |
| `plan.schedule` | Send | None | Counts and one level word. |
| `workflows.list` | Redact | The name of `workflow` | The mobile contract names a workflow by its id only. |
| `runs.countByTime` | Send | None | Counts by bucket. Only `timeline` draws it, which a phone does not draw yet. |
| `plan.dependencies` | Send | None | The names beside `from` and `to` are slugs, not titles. Only `dependency-graph` needs it. |
| `workflow.nodes` | Redact | `name` | The author's name for a node. The mobile run packet carries a node id only. |
| `workflow.edges` | Send | None | Node ids. Only `workflow-graph` needs it. |

Whatever is sent is resolved as the device, under the device credential's own scope
(`visibility.runs` and `visibility.workflows` in the mobile session). That is the view
contract's own rule: a binding is read as the caller, a source the caller may not read answers
`forbidden`, and a run outside its scope answers `not-found`, the same as one that does not
exist. A count is of the rows that device may see.

## The spec's own text

A spec holds text somebody wrote: its `title` and `summary`, section titles, labels, column
headings, nouns, `empty` lines and up to six notes. On the desktop it is drawn as inert text
inside Orrery's frame. The mobile contract has no rule for it: apart from artifact text, which
needs the owner's grant for that enrollment, every sentence a phone shows is the contract's
own. Whether a phone is sent a spec's text at all is a decision for the mobile contract's
owner, and this note does not make it.

## Where the two contracts do not fit yet

Each is checked against the code named above. A view packet has to settle them.

- **Unknown values.** In the mobile contract an unknown enum value fails the whole packet,
  with the attention `source` as the one exception. A view packet has to make `kind`, a
  field's `type` and a binding's `state` open names in the same way, or the first spec minor a
  phone does not know breaks every view.
- **Depth.** A mobile body may nest to depth 16. A spec may nest eight levels of nodes, and
  each level is an object inside a `children` array, so a spec at its depth limit with a table
  at the bottom is deeper than 16 before any packet envelope is added.
- **Size.** A mobile packet is at most 262,144 bytes. A `ui.data.query` result alone may be
  that large, and a spec is up to 65,536 bytes more. A spec and its data do not fit one packet.
- **Lengths.** The mobile contract counts Unicode code points. View limits count UTF-16 units
  (`cellChars`, and every string limit of a spec).
- **Numbers.** Every number in the mobile contract is an integer written as one. A view's
  `duration` is any finite number that is not negative.
- **Times.** The mobile contract takes RFC 3339 in UTC with `Z` and whole seconds or exactly
  three fraction digits. A view's `time` is any string `Date.parse` reads.
- **The validator.** `validateUiSpec` is TypeScript. A native renderer needs a port of it, or
  a projection that sends only what the daemon validated; the desktop does both, because it
  does not trust that a daemon validated. Which a phone does is not decided.

## The fixtures a renderer reads

`manifest.json` lists every fixture in this folder and what a validator must answer for it.

| Folder | Holds |
| --- | --- |
| `valid/` | Specs that validate, with the warnings each gets. |
| `invalid/`, `limits/` | Specs that are refused, with the issue codes, and specs at and past each limit. |
| `hostile/` | Spoofing, parser and load specs ([docs/AGENT-UI-SECURITY.md](../../../../docs/AGENT-UI-SECURITY.md) says what each is evidence of). |
| `newer/` | Specs from a minor this build does not know: what a writer refuses and what a reader keeps as placeholders. |
| `data/` | Canned `ui.data.query` answers, as a daemon sends them: every binding state, and a store whose names are hostile. |
| `feedback/` | Canned comments on a view. |

The answers under `data/` are the desktop's, before any device projection. A phone's fixtures
would be those answers with the fields above withheld, and they do not exist yet.
