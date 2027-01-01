# Implementation notes

## Everything is a custom property

`tokens.css` (generated from `tokens.json`) declares light on `:root` and dark under
`[data-theme="dark"]`. The theme attribute goes on `<html>` and nothing reads the theme in
JavaScript except the code that sets that attribute. Because the dark block is an attribute
selector, any subtree can be themed independently — that is how the documentation previews
show both themes side by side, and it is also how a light-on-dark preview pane inside the app
would work if one is ever needed.

```css
:root, [data-theme="light"] { color-scheme: light; … }
[data-theme="dark"] { color-scheme: dark; … }
@media (prefers-color-scheme: dark) { :root:not([data-theme="light"]) { color-scheme: dark; … } }
```

`color-scheme` travels with every block the generator emits, so native scrollbars and form
controls match whether the theme was chosen or followed from the OS; a light scrollbar on a
dark pane is the most common symptom of skipping this. The Electron window's own
background — painted before any CSS has loaded — is `surface-canvas` from `rawTokens` for
the resolved theme, set by the main process, so opening in dark does not flash white.

In the app, `packages/app/renderer/src/theme.ts` is the only code that touches
`data-theme`, and `main.tsx` applies it before React mounts so the first paint is already
right. The preference (`system`, `light`, `dark`) lives in the app's own `preferences.json`,
not the Orrery YAML; `⌘⇧L` cycles it and the main process mirrors the choice into
`nativeTheme.themeSource`, so the OS-drawn chrome follows too. `AppearanceProvider` gives
React components the actions (cycle, toggle, refresh) and nothing to read.

## The class layer

`packages/design/css/components.css` is the reference implementation of every component in this system as
token-bound classes, with no JavaScript and no hardcoded values. It is deliberately CSS-only:
this app will be built by developers in React, and a CSS layer they can adopt piecemeal is
more useful than a component bundle they must wrap. Names are `orrery-` prefixed and BEM-ish
(`orrery-chip`, `orrery-chip--failed`, `orrery-tree-row__label`).

`packages/design/src/component-api.d.ts` describes the props the React layer should expose
over those classes. It is documentation, not a shipped type package.

The React layer itself lives in `packages/app/renderer/src/ui` — the foundation set every
surface uses (status, text, controls, the object header, the state views) — and `#preview`
in a dev build renders all of it in both themes side by side. Primitives that belong to one
surface arrive with that surface; the shared ones belong here. When an implementation has to
diverge from `component-api.d.ts`, that file is corrected in the same change, so it stays a
description of what exists rather than a draft of what was once intended.

## A name and its value

Three places read out a set of names and the values Orrery holds under them: the variables a
run was started with (step detail's run summary), a node's configuration (the Workflows
inspector) and the variables a launch will send (the guided launch's review card). They are
one primitive, `KeyValueList` (`ui/key-value-list.tsx`, over `.orrery-kv` in the component
layer), so a value reads the same wherever it appears. Editing a value is not this: the
workflow editor's inspector and the launch form are `ConfigField` around a control.

- **It is a `<dl>`**, so a screen reader hears each value as the value *of* its name. The
  name sits in the inspector's narrow label column and the value beside it, a hairline under
  each — the inspector field's geometry without its control. The value column is
  `minmax(0, 1fr)`, never a bare `1fr`, and every string in it breaks inside itself rather
  than widening the pane. It is not a list of rows (rule 9): an item is as tall as its value.
- **Names are mono.** A variable or a config key — `maxBuildAttempts`, `workItem`,
  `autoApproveWhen` — is an identifier a workflow file, a plugin or the runtime declared, not
  a label a person wrote for the screen, so rule 8 puts it in the Machine group. It is
  `mono-id`, the mono style at the 12/16 the label had as `caption`, so the switch moved
  nothing; `.orrery-kv__name` sets it medium, so a mono name is told from the mono value beside
  it by more than position.
- **How a value is set is `ui/value-text.ts`'s decision, and never what it says.** A string
  is itself, without JSON's quotes; a number, a boolean, `null`, `{}` or `[]` is its JSON on
  the line, in `mono-body`. An object or an array is its two-space-indented JSON in a `Well`
  under its name across the list's width, clamped to eight lines with a **Show all** /
  **Show less** button (`aria-expanded`, `aria-controls`). The button is there only when the
  clamp, measured after layout and on every resize, actually cuts something off, and the whole
  value stays in the document for a screen reader either way. No recognised shape gets a
  friendlier rendering: the wire declares no type for any of these values, so the keys are
  printed verbatim in the order the value has them (rule 12).
- **A value can be withheld.** The launch review lists a sensitive input by name with the
  word *Withheld* in sans in its place; the list never reads that value, so it never reaches
  the document. An empty record draws nothing — why there is nothing is the caller's sentence.

The Attention correction cards set a correction's values the same way, as indented JSON in a
`Well`; a correction a person wrote as text stays prose.

## A status, and a column of them

**There is one status chip, `StatusChip`, and its box is the component layer's.** `.orrery-chip`
is `flex: none` and `min-width: max-content`: a minimum beats any `width` or `max-width` a
surface could hand it, so no chip is ever drawn narrower than its glyph and word, and a row
that runs out of room truncates its elastic column rather than the chip. `StatusChip` takes no
`className` — two surfaces once gave it a `12ch` column, narrower than "✓ succeeded", and the
word ran out past its own ground in both. A surface lays out *around* a chip.

**A list of statuses is a column, and `aligned` draws it.** `StatusChip aligned`
(`.orrery-chip--aligned`) is the longest status word's room plus the chip's own parts, written as
the width so the minimum above still wins for a longer label ("failed ×3"). The number is one
custom property on `.orrery`, `--chip-aligned-width`, because one other box must be exactly as
wide: a status column's row with no status — the run tree's never-run step — whose placeholder
takes the same property in the chip's type. The plan's schedule column mixes schedule badges
and settled items' chips, so `ScheduleBadge aligned` and `StatusChip aligned="schedule"` share
`--badge-aligned-width`, the longest schedule word ("waiting on deps"), and each row is the
mark, then its **why** — a control is accent and never sits on a state's tint (rule 5).

**`ch` in those widths is half an em.** CSS resolves `ch` against the "0" of the first face in
the element's stack, and both stacks lead with the bundled symbol subsets, which carry no "0";
so `ch` falls back to `0.5em` — 6px at `caption` — everywhere in the app, not to Plex's zero at
about `0.6em`. Every `ch` width here and in the surfaces (the aligned columns, a claim's run
column) was measured against that: `10ch` holds "succeeded" because the word is about nine and
a half half-ems at caption, medium. An unregistered custom property also resolves `ch` on the
element that *uses* it, so a box that borrows `--chip-aligned-width` is set in the chip's type
for the half-em to be the same size. Do not retune one of these widths by assuming Plex's zero,
and do not reorder the stacks to "fix" `ch`: the symbol faces lead so that no status glyph ever
falls through to the OS.

## An id on screen

**An id in a row or a header goes through `ObjectId`** (`ui/object-id.tsx`, over `.orrery-objid`;
`ui/object-id-model.ts` is the plain half). The object's name leads, sans, cut at its end, and
the id follows as a faint token: the kind's glyph from `semantics.json`'s `objectKind`, then the
last six characters in `mono-id`, with the whole id in the token's `title`. With no name the
token stands alone and is not faint. The token is `flex: none` and never wraps or cuts: a tail
cut short is a different id. Its accessible name is the kind's word and the tail ("run 7X8PXX").

- **Six characters for every format.** A ULID's first ten characters are its timestamp, so ids
  minted together share their head and differ at the end; the tail is the half that differs. A
  list where two ids share six lengthens just those, from the front, over the *whole* list's
  data rather than the rows in the window (`useIdTails`). An id in no format Orrery mints, twelve
  characters or fewer, is drawn whole, because nothing says which end of it identifies it.
- **Three variants.** `row` (the default), `header` — always faint, after a crumb's name and type
  label, and not re-saying the kind a screen reader has just heard — and `full`, the id verbatim
  with the tail lifted out of it, for a detail pane and for the records of exactly which object:
  a guided launch's receipt, a recorded correction, a link that could not be followed.
- **The whole id is one action away**: the token's `title`, **Copy id** in every crumb's menu,
  the palette's matching (`objectId` on a command, `detailId` on a row) and the detail pane.
- **An event is named by its sequence number**, `#148` — the run's own cursor, and what "as of
  event 148" counts — and its copy menu keeps the id. A palette label carries a token as
  `labelMachine` and a menu item as `labelId` or `hintMachine`; a string with a token in it is
  drawn by `MachineText`, the glyph as decoration and the kind as a word.

`renderer/test/object-id-guard.test.ts` fails on a raw id rendered as a JSX child, and on an
id prefix in `packages/core/src/ids.ts` that is neither an `objectKind` nor on its list of
prefixes no screen shows.

## Text that does not fit

One policy (RULES.md rule 15), stated once at the top of `components.css` and kept by every
class under it:

- **A bounded label never wraps.** `.orrery-chip`, `.orrery-badge`, `.orrery-pinned` and the title
  bar's waiting pill are one line, `flex: none` and `min-width: max-content`, so the outline
  always encloses the text. `.orrery-btn`, `.orrery-seg`, `.orrery-kbd`, a menu item and a crumb's
  type and version are one line and keep their width in a flex line. A label allowed to be
  longer than any box it sits in — an artifact reference's name (`.orrery-ref__label`), a crumb's
  name, a filter's id — is cut at its end *inside* its outline, and the caller puts the whole
  text in `title`. `text-overflow` has one value in the component layer: the end.
- **A number and its noun are one unit.** The renderer writes a count through `counted`,
  `countedOf` or `unit` (`renderer/src/ui/count.ts`): the noun agrees with the number, and a
  no-break space (U+00A0) joins them, so "4 changes" or "+2 nodes · 1 removed · 3 edges" can
  wrap only at the spaces around a ` · `. It is a character rather than a `nowrap` span so it
  holds in a `title`, an `aria-label` and a menu hint too. `count.test.ts` sweeps the sources for
  a count written as a bare interpolation.
- **A bar stays one line.** `.orrery-titlebar`, `.orrery-statusbar` and `.orrery-draftbar` are
  `nowrap`, and the object header's height is a token. Controls and counts keep their width;
  the sentence that gives way first — a draft bar's note, message or conflict, the editor
  bar's status, the status bar's read-only reason — carries `.orrery-truncate` and its whole text
  in `title`. Rows never wrap either (rule 9).

What wraps is a run of things in a card or a panel, between whole items: `.orrery-chips` (with
`min-width: 0`, so a run of chips never holds its parent open past the box), a filter rail, a
review's header. Settings' narrow stacked layout is the one declared multi-line control
variant: its buttons wrap their label *and* grow with it, so the outline still holds the text.
`text-overflow.test.tsx` reads these rules out of the stylesheet.

**A control's font reset never beats its type class.** A `<button>` or an `<input>` takes the
user agent's font, so each control class resets it with `font: inherit` — in one `:where()`
rule, at zero specificity. Written in the class's own rule, the reset came later than
`tokens.css` at the same specificity and beat the `orrery-text-*` class on the element: every
button, menu item, nav item, segment and crumb rendered at the shell's 14/20 body instead of
its noted `label`, and a `.orrery-bare` button set in `mono-id` was sans. `font-reset.test.ts`
holds every stylesheet to writing the reset only inside `:where()`.

## Density

Density is one attribute, `data-density="compact"`, set on a surface's root element. It
rebinds `--row-h` from `row-comfortable` to `row-compact` and tightens two paddings. Nothing
else changes — no font size, no icon size — because the point of the toggle is more rows per
screen, not smaller text.

A surface root is the element carrying `data-surface="<id>"` (`attention`, `runs`, `plan`,
`workflows`, `agents`, `config`). `⌘⇧D` toggles the surface that contains focus and the choice is
remembered by that id in the app's preferences, so the run tree can be compact while the
config form stays comfortable. `packages/app/renderer/src/density.ts` is the only code that
touches the attribute; a component that renders a surface root calls `useSurfaceDensity()`
so it gets its remembered density once it is in the document.

## Pane sizes

Every boundary between two panes is draggable and the size is remembered per boundary, the way
density is remembered per surface (#276). There are five, and they are the ones that exist:
sidebar ↔ primary pane, primary pane ↔ docked panel (which the workflow node inspector shares,
being the same kind of column), the Runs left column ↔ step detail, the run tree ↔ the event
timeline, and the Plan request rail ↔ the schedule or journal beside it.

A size is a **CSS custom property on the container whose track reads it**, and every track is
spelled `var(--pane-<boundary>, var(--<token>))`:

```css
.orrery-body {
  grid-template-columns: var(--pane-sidebar, var(--sidebar-width)) auto minmax(0, 1fr);
}
```

So the token stays the single statement of the default, an unset property *is* the default
rather than a copy of it, and there is never a second answer to "how wide is a side pane". The
`auto` track is where the splitter sits. `packages/app/renderer/src/panes.ts` holds the registry
of boundaries and the clamp, and is the only code that writes a `--pane-*` property;
`chrome/pane-splitter.tsx` is the control over it, and it goes in the **shell** rather than in a
surface, so a surface that lands later inherits a resizable edge instead of inventing one.

**A size is not always a length (#281).** Four of the five boundaries are between two
*columns*, and a column is sized to what it holds — a line of output, a rule sentence — so
520px means the same thing on a laptop and on a 34" display. The run tree over the event
timeline is not that: its default is deliberately a fraction (`minmax(0, 2fr)` against the
timeline's `3fr`), because neither half is sized to its content and what a person chooses is a
**ratio**, "more tree than timeline". So a boundary in the registry says which of the two its
size is, and the stacked one says fraction: its preference is a number between 0 and 1, what is
written to `--pane-runs-tree` is a percentage rather than a length, and a split chosen on a tall
monitor arrives as the same split on a laptop. Everything between the two ends stays px — the
drag, the arrow keys, the clamp, and `aria-valuenow`/`min`/`max`, because px is what the
separator moves in — and the conversion happens at the two edges only (`panePreferenceOf`,
`panePx`). The two stacked splits v0.6.0 added arrived with this answered: `plan-risk` (the
risk matrix over the risk register, #172) and `plan-decision` (the decision list over the
selected decision's matrix, #173) are both fraction boundaries, because a matrix sized by the
plan's scale and a register sized by how many risks there are have no length that is right on
every window. The graph's second, graph-only rail (#171) reuses the `plan-rail` boundary id,
so it shares the request rail's remembered width rather than adding a sixth column boundary.
A mode says where it scrolls: the risk register, the decision list and the schedule table are
the scrolling region of their split, the matrices and the canvas are bounded, and
`scroll-sweep.test.tsx` walks every entry in `PLAN_MODES` as it walks `SURFACES`.

Five rules it keeps:

- **Limits are tokens, not numbers in the component.** `--pane-min-sidebar`, `--pane-max-side`
  and the rest, emitted as `PANE_GEOMETRY` in `@orrery/design` because a clamp is arithmetic and
  no `var()` can be written inside one.
- **The breakpoints win.** Below `bp-sidebar-collapse` the rail is icons at its own width and no
  sidebar splitter is rendered; below `bp-panel-overlay` the panel floats at the token's width
  and neither is its own. A dragged width never fights a layout rule.
- **A window too narrow for the remembered size shows what fits, and remembers what was
  asked for.** The clamp is re-applied on every container resize and the preference is left
  alone, so widening the window again brings a person's choice back rather than the default.
- **The default is reachable.** `Enter` or a double-click on the splitter *forgets* the size —
  the property comes off the element and the key comes out of the preferences file — because a
  number written back would be a copy of the token that the next token change would not reach.
- **What was dragged is written down where the other preferences are (#280).** A pane size is
  the one remembered appearance a person can set *by accident*, and the boundary is the only
  place that says so — which is no use to somebody who does not know the window is wrong. So
  Settings' **App** section lists a row per boundary that has been dragged, with its
  size and a **restore**, and the palette carries a keyless **Restore the pane widths** for all
  of them at once. A boundary at its default is not listed: five rows reading "default" would
  bury the two preferences worth reading. Both write the same deletion the splitter writes.

## Graph view

How a graph canvas is drawn — which way its layers run, and whether its minimap shows — is the
third thing remembered per person beside densities and pane sizes. It lives in the same
`preferences.json`, under `canvases`, keyed by canvas the way density is keyed by surface:
`workflow` for the workflow viewer and the editor (one canvas, with and without hands) and
`plan-graph` for the dependency graph. Both fields are optional and absent means the default
(left to right, minimap shown), so a file stays silent about graphs until somebody turns one.
It goes through `Appearance.set` like every other preference; the canvas reads it with
`preferences()` and hears it change through `subscribe` (`ui/use-graph-preferences.ts`),
because it is not an attribute anything else could watch — it is what the layout is computed
from.

**It is never written into the workflow.** Not into the YAML, and not into
`workflows/.layout/<id>.json`, which holds pinned positions for everybody who edits the
workflow. The editor keeps those pins in the horizontal frame they have always been in and
draws them through `toDirection` (`workflow/layout.ts`) when a person reads top to bottom, so
the direction is a view and nothing a draft has to record.

## The keyboard map and the palette

There is one registry and the palette is a view of it. A component registers
`{ scope, key, label, action }` on the `KeyboardMap` for as long as it is mounted
(`packages/app/renderer/src/keyboard-map.ts`); `⌘K` lists every registration with its key
beside it. That is the mechanism behind "every action in this map is also in the command
palette" — not a second table that has to be kept in step.

**The key is the optional part (#205).** The design's key table is deliberately short, and a
command worth doing but not worth one of the letters left registers without a key: it takes a
slot of its own, nothing can dispatch to it, and the palette draws its row with no chip. The
palette is then the only way to it, which is a decision about how prominent the command is
rather than an admission that it is unreachable. **Cancel the run this is waiting on** and
**Resume the run this is waiting on** were the first two; as of #178 every write action in
the app is one of these (see "Palette write actions" below).

Four rules fall out of it:

- **Scope comes from focus, not from a mode flag.** A component that owns a scope marks its
  subtree with `data-kbd-scope="run-tree"` (`scopeProps` writes the attribute), and a press
  is offered to each scope from the focused element outwards before `global`. Two surfaces
  may therefore both bind `F`. Binding it twice in *one* scope throws at registration
  rather than picking a winner at dispatch.
- **In a text entry only modified keys and `Esc` dispatch.** `J` in the palette's query
  field is a letter, not a selection move three layers below it.
- **On a focused control, `Enter` is the control's.** A button, a link, a `summary` or a
  checkbox activates itself on `Enter` and `⇧Enter`; the map does not dispatch the press or
  `preventDefault` it (`activatesItself`). Without this a scope's `Enter` ran instead and
  cancelled the button — on an Attention card, **Always deny** answered with the card's
  selected **Allow once**. The scope's other keys still reach it from a control (a digit on an
  option button chooses), and a list, tree or canvas is a single tab stop whose rows are
  `aria-activedescendant`, so its `Enter` is unchanged. A `Menu` item is the one native button
  the map still drives: its menu's `Enter` *is* that click. `Space` the map cannot bind at all.
- **`Esc` is one shortcut over a stack, not a handler per component.** Layers push
  themselves onto `LayerStack` while they are open, and `Esc` closes the one that opened
  last. A layer holding text a person typed and has not sent reports `hasUnsentDraft` and
  the key is swallowed instead — the second half of the rule, and the reason the stack
  exists rather than a boolean.

The palette's own rows come from two places. Commands come from the map. Objects — recent
runs, work items, agents, config files, workflows — and search results come from sources
the surfaces register (`palette/sources.tsx`), because that data belongs to the surface
that holds it. Three are registered as of #206 — recent runs, agents, and search over step
and artifact names — and they sit beside the palette (`palette/object-sources.tsx`) rather
than inside a surface, because they are reads of the store rather than views of what a
surface holds. Every row hands back a canonical `orrery://` URL and is opened through the
route table, which is what keeps one resolver for links, crumbs and palette rows alike.

Focus stays in the query field for as long as the palette is open. The highlighted row is
*selection* — `aria-activedescendant` on the field, the accent rail on the row — which is
why it does not draw the focus ring.

### Palette write actions (as built, v0.5.0)

Every phase-2 object write the daemon serves is a keyless row on the object in focus (#178):
answer a gate
or an ask with each option it offers, cancel or resume a run, start a run, waive a
dependency, decide or reopen a decision, move a risk along its lifecycle, release a claim,
and the Agents surface's two from #176. Nothing was added to the chrome of any screen,
which is the point of "the palette is the only place a phase-2 write action needs to be
discoverable".

**Two writes are deliberately not rows.** `config.set` is the save bar (`.orrery-draftbar`):
it does not write an object, it writes a *file* against a draft that is sitting on the
screen, and a command that saved a form from somewhere else would save edits nobody was
looking at. And a permission ask's "always" answer stays on the card, because only the card
can read back what the daemon actually wrote — `alwaysOutcome` (`attention/card-model.ts`)
has to see `permission.refused`, `permission.added` or neither before it says "Orrery will
not ask again", and a palette row that had closed the palette would have nowhere to say it.

**Absent, or disabled with the reason — never silently dead.** One hook asks both questions
(`palette/use-write-actions.ts`). Where the daemon does not serve the method the row is *not
registered*, and a screen with no cancel row reads as a viewer rather than as something
broken. Where the daemon is simply not answering the row stays, `aria-disabled`, with
`useWritability()`'s own sentence in `.orrery-palette__why` — the same sentence `Button`'s
`disabledReason` shows. A disabled row keeps its place in the roving order and is only
skipped by `Enter`: the reason is *on* the row, so an order that stepped over it would put
the reason out of reach of the keyboard.

**The question is asked per method, not per capability.** Every row names the wire method it
calls — `runs.cancel`, `decisions.decide`, `claims.release` — and `methodPresent` answers it
from the connection snapshot's `methods`, which is `hello.methods`, which is `Object.keys` of
the daemon's own dispatch table. `runs.control` is one word over four of those tables, so the
capability alone is wrong in both directions: it would draw a waive row at a daemon serving a
store with no plan in it, and hide a release row at a daemon that answers `claims.release`
without claiming the capability. A daemon too old to list its methods falls back to the
capability, inside `methodPresent` and nowhere else.

**A row acts on the object it names, or on nothing.** The palette reads its rows when it
opens and runs one later, and a push can arrive in between: an Attention card answered from
the CLI, a permission ask sorted in above the card the rows were drawn for. So a card's rows
look their ask up again by id when they run, and when it has gone or now asks something else
— another question, other options, another run — they send nothing, not an answer and not a
cancel, and the surface's report line says so. They never fall through to whichever card is
current by then.

**A destructive row confirms inline, as a second state of the same row.** `Shortcut.confirm`
and `tone: "danger"` say so, and the palette arms the row on the first `Enter`: the label
becomes the confirmation ("Cancel Database schema ☰ JH7X8P — confirm"), the row takes the danger tone — the
colour *and* the `✕` it leads with, since colour is never the only channel (rule 4) — and a
second `Enter` commits. A second *press*: a held key's auto-repeat arrives as the same key
again, and on an armed row it is ignored rather than committing a confirmation nobody has
read. Typing or moving the selection disarms it; `Esc` closes the palette,
which unarms with it, since the armed row does not outlive the list it is in. Nothing has
been sent in the meantime. There is no dialog, deliberately — a modal over this modal would
move focus out of the query field, put a second layer on the stack for `Esc` to unwind, and
ask the question somewhere other than where the person is looking. Cancel, waive and release
carry one; resume, decide and reopen do not, because re-driving a parked run, deciding a
decision and reopening one are all acts with a way back. A destructive control on a list row
outside the palette asks the same way, on its own row — the Agents surface's claims are the
first ("Releasing a claim", below). An edit to a draft is not that act even when it takes
something out: the policy panel's **Remove** drops a grant from a draft that only **Save**
writes and **Discard** takes back, and the workflow editor's **Delete** and **Delete edge**
take a node or an edge out of a draft that `⌘Z` restores and only **Review and publish**
writes, so none of them asks or wears the danger tone ("Agents write", below, and
`70-workflow-editing.md`). The rule, then: confirm only the act with no way back — cancel,
waive, release, discard a draft — and confirm it on the row it was asked on.

**A destructive row is never first.** It sorts below every other command, whatever scope it
is in, for the reason a gate's destructive option is never bound to `1`: the first row is
where `Enter` lands and where a held key repeats. It holds for the list as it is offered;
typing re-sorts by match score, so a query of "cancel" can put the cancel row at the top —
which is the query asking for it, and all `Enter` does there is arm the row.

**A command that needs an argument opens a picker.** `Shortcut.picker` replaces the palette's
list with a `Menu` of the choices — the app's one popover primitive, controlled the way a
deep link controls one, so the roving keys, the placement, `Esc` and the focus contract are
every other popover's. The choices are read when the row is chosen and never on open, so
`⌘K` costs nothing extra for the person who wanted something else. Three use it: **Start a
run** (the workflows), **Decide** (the decision's options) and **Update risk** (the statuses
the risk is not already in).

**Start a run asks for a workflow and for nothing else.** The picker lists `workflows.list`
— name, id, version and node count — and the choice calls `runs.start { workflowId }` with
no vars, so the run takes the workflow's own; the row says "starts with the workflow's
default vars" rather than leaving that to be discovered. **A vars form is specified
nowhere**, and `WorkflowSummaryView` does not carry a workflow's `inputs`, so a form here
would be inventing its own fields (rule 12). The run is opened through the route table like
every other link.

**Two things #178 asked for and did not get, on purpose.** *Start a run for this request or
work item, with its vars* is not built: `runs.start` takes a `workflowId` and vars on the
wire and takes no work item at all, so the row would have to guess which workflow a work
item means and which vars carry it there — inventing both (rule 12). The plain **Start a
run** above is what is left when the guessing is taken out. *Config: show in YAML* is not
built either: the config surface renders a form over a schema, the raw document is a read
the daemon already serves, and a palette row that opened a viewer over it would be a second
way to look at the same file rather than a write. Both stay open as their own work.

**A palette label sets its ids in mono, and an id is its token.** `Shortcut.labelMachine`
names the substring of the label (and of the confirmation) that Orrery produced — an id token,
a decision key — and the row draws that span in `mono-id` and the rest in sans, because mono
means Orrery produced it and "Release claim on Database schema `⬡ 5M579G`" is two voices in one
sentence (rule 8). A label never carries a raw id: it names the object and follows the name
with the token from `idText`, which the palette draws as an `ObjectId` token — the glyph as
decoration, the kind as a word, so the option is named "… work item 5M579G". The whole id is
the shortcut's `objectId`, matched and never drawn, so pasting it or typing the tail a row
showed still finds the row. It is a substring rather than a second string so that the label
stays the one thing the query matches and the one thing that names the option.

## Popovers are one primitive

`Menu` (`renderer/src/ui/menu.tsx`) carries the whole popover contract, once, and every
popover uses it — the crumb's counterparts today, the schedule badge's explanation, the
artifact version menu and the risk cell's detail as they land.

`↑`/`↓` move with wrapping, `Home`/`End` jump, `Enter` chooses, a letter jumps to the next
item starting with it. Focus moves onto the first item on open — the first that is neither
disabled nor `danger` — and back to the trigger on close — a choice, a second press on the
trigger, or `Esc`. The one exception is a press *outside*: focus is already going where the
person clicked, and dragging it back would fight them. A `disabled` item is shown and named
but skipped by the arrows, because a menu never hides what it cannot do; an empty item list
renders no trigger at all, because a disclosure onto nothing is worse than no disclosure.

**A destructive item is never first, and never where focus lands.** `MenuItem.danger` draws an
item in the danger tone led by `✕`, and the menu steps past it when it chooses where to put
focus on open, so an `Enter` pressed out of habit chooses the safe thing — the rule a gate's
destructive option and the palette's destructive rows keep for the same reason. The menu does
not re-sort what it is given, because the order of a list is the caller's to mean something
by; listing the safe choice first is the caller's half. A menu whose only choices are
destructive puts focus on the list itself, and `↓` enters it.

**A menu stands on `surface-raised`** with `shadow-popover`, which is what that pair is for. It
stood on `surface-overlay` — the scrim behind a modal, which never carries text — until the
design-conformance review, so every menu was see-through grey. **An item's `hint` is a one-word
meta** (a type, a date) in the eyebrow style, uppercase and unwrapped; a sentence a menu has to
say is its `note`, which wraps. **Machine text is `hintMachine`**, the same trailing meta in mono
and never re-cased — an intent id, a workflow's `id · vN · N nodes`, `orrery://` — because the
eyebrow's uppercase turned `ai-sdlc` into `AI-SDLC`. An item that names an object with an id
takes it as `labelId`, drawn after the label as a faint `ObjectId` token (runs of one workflow
share a name, and the token is what tells them apart); `labelKind` names the kind of an
unprefixed id, and `nameless` puts the token in the label's place for an object with no name,
with the label said as words for typeahead.

The arrows, `Home`, `End` and `Enter` are registered on the `KeyboardMap` in a `menu` scope,
so the palette lists them and innermost-first resolution stops them colliding with the
`↑`/`↓` of a list underneath; they are registered only while a menu is open, and refcounted,
since two open menus must not be a double-binding error. **Typeahead is deliberately not in
the map**: a letter in a menu is typing into the widget, not a command — it has no stable
label, and A–Z would bury the commands that matter. `Esc` is not the component's at all; the
menu pushes onto the layer stack and the one global `Esc` closes the topmost.

**Placement flips rather than clips.** `placeMenu` is a pure function from the trigger rect,
the menu's size and the viewport to `{ block, inline }`, which the component turns into
`.orrery-menu--above` / `.orrery-menu--end`. Being pure is what makes it testable with real
numbers under a DOM that has no layout engine; the measurement is injectable for the same
reason. A menu larger than the window does *not* flip — both sides clip, and moving it would
only cost it the tie to its trigger.

## The type and glyph proof

`#type` in a dev build (`renderer/src/preview/type-proof.tsx`) is where the bundled faces get
checked. The font build proves every declared file contains every codepoint claimed for it;
only a renderer can show the glyphs look right next to the words, at chip scale, in both
themes. Every type style in `tokens.json` with real sample text, the eight statuses as chips
and as bare glyphs, the connection states, two ids per row in `mono-id` so the tracking can
be read, and `mono-log` output with the box-drawing rules the stream uses.

Nothing on it is re-declared — the scale comes from `tokens.json`, the glyphs from the
presentation maps — and a test reads those sources off disk, so the page cannot quietly stop
covering a style or a glyph.

Its point is the **bundled-faces toggle**, which swaps the declared stacks for the same
stacks minus every bundled family. The failure this catches is silent: a glyph that falls
through to the OS still renders, just in a different typeface, and nobody notices in a
screenshot taken on the machine that happens to have the font. The rule for reading it:
anything that does not change when you flip the toggle was never coming from a bundled face.

## Virtualised rows

Rows are fixed height by token, which lets the virtualiser compute offsets arithmetically. Two
consequences the implementation must respect: a row never wraps, and a row never grows for its
content. Anything that needs more than one line is a two-line row variant with its own token
height, declared as such, not an ordinary row that happens to be taller.

`renderer/src/list/` is that virtualiser (#155), and the arithmetic is a plain module with a
plain test (`list-window.ts`). The height is *read back* off `--row-h` from the scroller's
computed style rather than restated in TypeScript, which is what makes `data-density` an
ordinary re-measure rather than a special case, and what stops a second statement of a token
from drifting from the first. A viewport nothing has measured — first frame, a hidden pane, a
DOM with no layout — is an ordinary case and not an error: with no pixels to divide by, the
window is a fixed *count* of rows around an anchor. Dividing by a zero row height would render
all 50,000 rows, which is the freeze the virtualiser exists to prevent, and substituting a
guessed height would be the second statement the design forbids.

Two-line rows are `.orrery-list--two-line`, whose height is `calc(var(--row-h) * 2)` — a ratio to
the bound height, never a literal. The class is in the component layer beside the row it varies,
and there is deliberately no second row height in `tokens.json`: a two-line row is two of the
bound row, so density rebinds it with nothing else to keep in step. A surface's own two-line
row — the claims list's, while it asks or says what a release did — uses the same arithmetic.

## Scrolling is structural, not remembered

`body` is `overflow: hidden` and `.orrery-window` is a three-row grid of `--bar-title` / `1fr` /
`--bar-status`, so a box that outgrows its share is **clipped, not scrolled**: no scrollbar, no
wheel, no keyboard way down. Content below the fold does not exist. That makes "did this author
remember a scroller" the difference between a screen working and half of it being silently
unreachable, which is not a thing to leave to memory (#275).

Two boxes in the shell own it so that a surface does not have to:

- **`.orrery-main`** and **`.orrery-panel`** are `min-height: 0`. A flex or grid item's automatic
  minimum size is its content, so without that declaration a tall child stretches the column
  past the window instead of being bounded by it — and an `overflow-y: auto` under an unbounded
  parent has infinite room and scrolls nothing. Every box between a scroll region and the pane
  needs the same, which is why `min-height: 0` is on almost every layout class in the renderer's
  stylesheets and is never a tidy-up.
- **`.orrery-panel__body`** is the dock's one scroll region, so whatever a surface hands up as
  `content.body` scrolls without knowing it is in a dock. A surface cannot answer that question
  for itself — it does not know how tall the column is, or whether it is a grid column or an
  overlay — so it does not have to. `.orrery-panel`'s own `overflow: hidden` is the clip that
  keeps the enter animation and the overlay's shadow inside the column, and the head stays
  outside the region it labels.

A surface then chooses between two shapes, and the choice is about what it *is*:

- **A stack of content scrolls at its root** — `flex: 1` for the pane's height, `overflow-y:
  auto` to scroll against it. Attention is the one that needs it: its cards are deliberately not
  fixed-height and not virtualised, so a handful of gates with consequence lists is taller than
  the window, and it is the screen whose whole job is showing what is blocked on a person.
- **A split layout scrolls in its regions** — Runs, Plan, Settings, Agents and the workflow viewer
  each bound their columns and put the scroll on the region that holds the long thing. **Do not
  then also scroll the root**: two scrollers in one column is the second-scroller trap, and
  nothing may nest a scroller inside `.orrery-list__scroller` — the virtualiser windows rows
  against that box, and a scroller inside it takes the wheel and breaks the arithmetic.

A region that holds a `VirtualList` inside a scrolling root needs a **floor**, not just
`flex: 1`: with the column overflowing there is no free space to grow into, and an item whose
flex basis is zero shrinks to nothing — a "Failed" heading with no failures under it.
`.orrery-attn__failures` states six rows as `calc(var(--row-h) * 6)`, a ratio to the bound row
height in the manner of `.orrery-list--two-line`.

Scrollbars need nothing: `color-scheme` travels with every theme block the generator emits (see
the top of this file), so a scroller is in the theme the moment it exists.

There are **two guards, and they answer two different questions** (#277).

`packages/app/renderer/test/scroll-sweep.test.tsx` is the cheap one. It walks `SURFACES` — so
the sixth surface is swept the day it is added — installs the real stylesheets off disk, and
asserts that each surface declares a scroll region and that every box between that region and
the pane is bounded. It does not measure: happy-dom has no layout engine, so "is this taller
than the window" is not a question it can answer. The *declaration* is what the next author
gets wrong, and this fails in a second when they do.

`packages/app/test/smoke/app-shell.spec.ts` is the expensive one, and it is the only place in
the repo with a real layout engine and a real window. It sets the window to 1280×340 — too
short for any surface — and then asks what the sweep cannot: that the box which is supposed to
scroll **actually overflows** (`scrollHeight > clientHeight`), that it takes a scroll to its
end, and that the last thing in it is **inside the box** once it is there. The last of those is
what catches a scroller that scrolls the wrong box: a rule that takes its height from an
unexpected place — a `position: absolute` up the tree, a grid track that resolved differently,
a `height: 100%` against a parent nobody gave a height to — declares everything correctly and
still hides content. The docked panel is measured the same way with the Plan inspector in it,
which is the content that most easily outgrows a 420px column.

## Event-sourced rendering

The event log is the source of truth and the UI is a projection of it. Two implications for
the design:

- **Every view has a cursor.** A screen is never "current" in the abstract; it is current as
  of event *n*.

  The cursor is **per run, and it is drawn beside the run it describes** — the event
  timeline's sticky header reads "as of event *n*", from `runs.events`'s `lastSeq` and the
  highest `seq` the surface has applied (#157).

  **The status bar's cell stays empty**, and that is settled rather than pending. Sequence
  numbers are per run and the app holds one store-wide subscription, so there is no single
  number for a bar that outlives any one run's selection to show; an invented one is what
  rule 12 forbids, and a zero would be a lie. The connection snapshot still carries
  `eventCursor` through a reconnection and a test proves it resumes — that is the machine's
  guarantee, not a number for the chrome to print.
- **Replay is the same code path as live.** Opening a finished run replays its events into the
  same components that render a live one. There is no separate "historical" rendering, which
  is why the timeline and the output pane must read well both while updating and at rest.

## Streaming

Agent output arrives as ACP updates over the WebSocket. Batch renders to one frame per 100ms
under `requestAnimationFrame`; a per-token DOM write will cost more CPU than the agent does.
Commit once per frame. Do not re-render the run tree on every agent update — step status
changes are a different, much rarer event stream, and the tree subscribes only to those.

Two things the implementation settled (#158), both worth knowing before writing a second
streaming surface:

- **A row is a line; the buffer counts events.** The output pane virtualises over lines at
  `row-log`, because a fixed row height is what makes a window over a stream possible at all
  — so a line longer than the pane collapses to a count of what was left off rather than
  wrapping into a second row nothing has accounted for. The *buffer*, though, is 50,000
  **events**, per `30-long-running-content.md`: one `agent.update` renders many lines, so
  that is a larger buffer than 50,000 lines, not a smaller one.
- **A line's number is its event's `seq`, not an ordinal.** Once the buffer has trimmed, or a
  page has been loaded in front of it, there is no absolute line number Orrery can supply — so
  the gutter shows the sequence number the line came from, and it repeats when one update
  rendered several lines. That is what makes the trim boundary addressable.

**The docked panel has an owner.** The artifact it holds is a context at App level, not state
inside a surface, so a chip on a step, a gate card and an `orrery://artifact/spec.md@v3` deep
link can all put one there. Opening the panel itself stays the chrome's.

## The shape of a surface

`renderer/src/runs/` is the first surface with real data behind it and the shape the others
should take. Four files, and the split is the point: the arithmetic most likely to be wrong
and least well read by a DOM test (ordering, the text filter, folding a notification into a
row) is a plain module with a plain test; the data is one hook; selection and its keys are
another; the markup is composed from `ui/`.

**A surface never polls. Run patch notifications do not trigger whole-list rereads.** One read
on mount and per filter change, then the stream. A notification about an object the list has
never seen is resolved with a single read *scoped to that object* and inserted in order — a
`run.changed` carries a status and a cursor, not a name or a creation time, so there is no row
to draw from it alone, and an `input.opened` carries the question but not the run's name, how
long it has waited or the artifacts the decision is about. One `runs.get`, or one
`inputs.list` for one run; never the list again.

`plan.changed`, `config.changed` and `workflows.changed` are scoped invalidations,
not full-object patches: their consumers reread the affected snapshot. Reconnect generation
changes can require fresh reads too. Keep these recovery reads separate from periodic polling;
not every data family yet has a complete reconnect convergence contract.

Attention is the second surface in this shape and departs from it in one place, deliberately:
its cards are not rows, so they are not virtualised. What is bounded there is the number of
things blocked on a person, which is a number somebody is already unhappy about; the failed
runs below them are rows and are a `VirtualList`.

**Filtering is a filter, not a search** — the IA rules out a global search screen. The halves
differ deliberately: a status filter is a list parameter, so the daemon applies it to the
whole store; a text filter is applied locally to what is already held, because the protocol
has no text parameter and a "search" that only saw the current page would be a lie. Say
which in the count: "3 of 7 runs".

Every `StateView` kind is reachable and each means one thing — `loading` while the call is
out, `error` when the daemon answered badly, `disconnected` when there is no daemon at all,
`empty` when the store is genuinely empty, `no-results` when a filter emptied it. Three more
say why one object or one bound read has nothing to draw (#1971): `no-access` when the daemon
refused the read to this person, `not-found` when what was asked for is not there, and
`unavailable` when it exists but cannot be drawn here (a view revision this app cannot
validate, a data source this daemon does not answer). None of the three is `empty`, which
would say "there is nothing" where the truth is "you cannot see it". With rows
already in hand, a lost connection keeps them, marks them stale and **stops the clock**: an
elapsed time accruing against a daemon that is not talking is an invented number, which
rule 12 forbids as much as any other invented value.

### The Views surface (incubating, #1971)

`renderer/src/views/` is the surface over `ui.views.*`. It is listed by `surfacesFor(methods)`
in `chrome/surfaces.ts`, which returns the seven surfaces unless `hello.methods` holds
`ui.views.list`; the rail, the `⌘<n>` bindings, the palette source and the route's
"this daemon does not offer views" notice all read that one answer. The list is the person's
views from `ui.views.list`, re-read when the daemon pushes `ui.changed` and never on a timer;
the open view is `ui.views.get` for the revision chosen, drawn by `RenderView` in a
`ViewFrame` with `useViewData` for its bindings. Looking at a revision is a read: only **Use
this revision** (`ui.views.activate`) changes which one the person sees. The app has no call
for `ui.views.save`, so it cannot author a spec. The list pane is the `views-list` boundary in
`panes.ts`, `--views-list-width` wide by default and never dragged under `--pane-min-side`; the
list scrolls in its own column and the open view in its own. A row with something waiting (an
agent's draft, a proposed revision) is the declared two-line variant, with the label under the
name.

Every write control is absent when the daemon does not list its method and disabled with the
reason while the daemon is away. A refusal is said on the view it was about and announced, in
the app's words for the daemon's `details.reason`, never in text from a spec. Delete arms the
row as a declared two-line variant: **Keep** first and focused, **✕ Confirm delete** beside
it, what it removes on the second line, `Esc` through the layer stack. When a row leaves,
focus goes to the next row, or to the list when none is left.

**Comment and Compare (#1972).** Both point at a view's nodes from outside it, through one
seam: `RenderView` takes a `frame` component and draws each node inside it, telling it the
node's id, the word for its kind and its label (`agent-ui/outline.ts`) and nothing else of the
spec. `views/comment-mode.tsx` is Comment's frame, a bar above each node that is a button in
the flow of the view, so nested nodes nest and no target covers another; the comments are
handed up to the docked panel as Plan hands up its inspector, and only a person asking to see
them opens the dock. `use-view-feedback.ts` reads `ui.feedback.list` when Comment is on and
again when the view's `seq` moves, and sends `ui.feedback.add` and `ui.feedback.resolve`; the
text is normalized to NFC, trimmed and checked with the protocol's own schema before it is
sent. `views/compare.tsx` reads a second revision and draws the two side by side, each with
its own `useViewData`; `compare-model.ts` is the difference, over two specs `readSpec` has
read: nodes by id, added, removed, changed (the props named) or moved, and bindings by id. A
difference is marked by a word and a stroke style, with no colour of its own.

### The Evals surface (incubating, #2475)

`renderer/src/evals/` is the surface over `evals.*`, listed by `surfacesFor(methods)` as Views is.
`use-evals.ts` holds the reads. `evals.changed` names an experiment and nothing else, so it is a
reason to read again: one experiment and its open trials whole, and in the list that one experiment
alone, folded in by id, so a running experiment moves without the pages being read again. Suites are
files with no push, so they are read when the surface opens and by **Read again**. Every read and act
is bound to the connection it was shown under (`src/main/bound-calls.ts`, the mechanism Views' fence
now shares).

Where one version stands against another is `comparisons[].text`, drawn as it came. The app has no
arithmetic of its own for it, so the page and the command line cannot disagree. The marks for a
trial's verdict, a comparison and an experiment's state are `evalVerdict`, `evalComparison` and
`evalExperimentState` in `semantics.json`; they are not run statuses and are not drawn as chips.

The grid is a `VirtualList` in its `grid` role, so only the rows on screen are drawn. Its
`activeDescendant` prop names the selected cell where every other list names the selected row, and a
cell's accessible name is its case, its version and every count in words. With more versions than
fit, the box around the list scrolls sideways, header and rows together; a column is never narrower
than `--evals-cell-width`.

The suite editor (#2476, protocol 2.177) keeps the file's own document as its draft, with nothing
filled in, and the daemon writes only what differs, so comments and order stay. Drafts live in
`suite-drafts.tsx`, outside React, keyed by workspace and file. `suite-model.ts` has the
rules: text that is not a value yet is kept as text for the check to speak about, `mergeDraft` puts
one person's changes on another's by id, and `problemsOf` hands each problem to the field that takes
it, or to the part around it when none does, so none is lost. Checks are the daemon's
(`evals.suites.check`), asked when typing rests; the app has no rules of its own for a suite.

A save whose answer is lost is not a refused save. It is written down in its draft before it is sent,
and only an answer that `settlesAct`, or the file itself, crosses it out: the editor reads the file
again, at once or when the daemon answers, and says whether it has the changes, is as it was, or has
somebody else's. Until then nothing more is saved. A draft is kept by workspace, so it outlives a
daemon's restart: `useUpdateDraft` is told that it is `kept`, and `ConnectionBoundary` does not ask to
discard it. An app update still waits for it.

A plan names the experiment it would start, and is held while the person looks at it: pressing Start
again after a lost answer sends the same id, so it cannot start a second one.

### The Memory surface (experimental, #1407)

`renderer/src/memory/` is the surface over `memory.*`, listed by `surfacesFor(methods)` as Views
is. `memory-model.ts` is what it decides (order, filters, which controls a note has, the words,
what the form sends), `use-memory.ts` reads `memory.list` when the surface opens, on a new
subscription and on `memory.changed`, and sends the changes, and `memory-surface.tsx` draws it.
The list is a two-line `VirtualList` in the `list` scope; its pane is the `memory-list` boundary,
`--memory-list-width` wide by default. A waiting note is Attention's `ProposalCard` and the
Digest half is Attention's `MemorySection`, given a period and its own sentence on when it is made.

What was read, a change in flight, its outcome and a half-written note belong to the connection
scope they began under. When it moves they are hidden in the same render and an answer that lands
later is dropped. Pausing learning is an edit on the Settings draft (`memory.learningPaused`), so
it is reviewed and saved in Settings and nowhere else.

## Writing, and the alerts that come of it

**A control asks whether it may write; it does not find out by failing.** `useWritability()`
folds the connection state together with whether `runs.control` is in `hello.capabilities`
into "can write, or why not", and the `reason` is shaped for `Button`'s `disabledReason` so no
control composes its own sentence. A daemon started `--read-only` omits the capability *and*
the methods, which is why file mode needs no second code path: the buttons are already gone.

**The OS half is in the main process and is Electron-free.** `src/main/alerts.ts` holds the
timing — the tier table's immediate / 60 seconds / on failure, the unfocused escalation, the
coalescing — behind an `AlertsPort` the main process implements over `Notification` and
`app.dock`, so the part with the rules in it is a plain module a test drives with fake timers.
The renderer hands it what is open and it diffs; the badge it sets is the same one count the
title bar shows. The gate's delay is measured from when the gate was *asked*, not from when
this process heard about it, so an app opened onto a ten-minute-old gate has already missed
it. There is no "show the window" call on the port at all — that is how "a permission ask may
take attention only inside a window that already has focus, and nothing raises a window at
anybody" is guaranteed rather than remembered. A click comes back with the item it was about
and is resolved through the route table, like every other way of arriving at an object.

## Config surface (as built, 0.7.0)

**The configuration studio is the surface.** Config is `ConfigurationStudioSurface`
(`config/configuration-studio-surface.tsx`); the v0.5.0 form that was its fallback was removed
in #1367 (next section). Named **Settings** since 0.9.0 (#1366). The studio's object header holds
the **Form** view (Edit YAML is under the form's Advanced, #1362); **Launch work** moved to the
Runs filter bar in #1366 (guided launch, see `90-setup-launch-and-maintenance.md`). Prompt templates moved to the Prompts tab
of Workflows (#1380). Under the header, before the document, sit the first-run project setup and the local
diagnostics sections (also in that file); the permission sidecar and the application preferences
follow the document, as they did before.

**One review, then one Save and apply** (#332, #1363, `docs/configuration-generations.md`).
The draft bar reads "Draft retained in this window" and carries **Validate and review**,
**Save and apply** (primary; Mod+S) and **Discard draft**. Validate returns a review: the
changed paths in `mono-id` with their kind, with the values withheld, and **Review private
YAML** to see the exact candidate bytes that will be saved. A change to permission policy adds
one checkbox, "Confirm the reviewed permission-policy changes", and Save and apply stays
disabled, saying why, until it is ticked. Underneath, Save and apply is still two calls:
`config.set` writes the reviewed bytes, then `config.apply` applies exactly that revision
against the generation the save reported, after the save's reopen bind has settled. It closes
with one sentence (`ConfigurationStudio.saveAndApply`): "Saved and applied", the restart step
when the change needs one (#1358: "Quit and reopen the app" for the app's own daemon, "Restart
orrery serve" for any other), or "Saved, but not active" with what to do next. **Apply saved
configuration** appears only while something saved is not active: an apply that was refused
by a precondition or not answered, or, after **Read current configuration**, a saved revision
the daemon reports as pending. The saved source's state in words, the saved revision and the
active generation are folded under **Details**; with no generation it says activation status is
unavailable rather than claiming one.

A boolean field is a native switch (`role="switch"`) with On or Off beside it, and deleting a
number field's text clears it, back to its default where it has one. The daemon supplies the
default of a non-secret field from an audited table (`packages/daemon/src/config-form-defaults.ts`),
never by reading Zod's getter, so "Default when absent" shows a value for those fields; a field
that may carry a credential still shows none.
A field's reset reads "Reset to default" when leaving it out gives a default and "Clear" when
it does not.

**A refusal keeps the edits, not the review.** A stale target, a refused write or an
unacknowledged write leaves the person's edits in the draft, but a review is only good for the
exact candidate and target it was made against. A target change clears the review, a failed
raw save leaves the draft blocked, and reconciling the form after **Read current
configuration** invalidates the adapter's review. In each case the next Save needs a fresh
**Validate and review** of the edits as they now stand. The bar is the `.orrery-draftbar` class
the workflow editor also uses. It is drawn inline, not through `DraftBar`, so `DraftBar`'s
`returnFocus` rule is not wired here yet: that is a known gap, not a design choice. `⌘S` saves a
reviewed draft, registered in the `config` scope once there is a review to save.

## Config surface: the retired v0.5.0 form (#1367)

The v0.5.0 surface (`LegacyConfigSurface`, its flat form `config-form.tsx` and the read-only
`permissions-view.tsx`) was removed in 0.9.0, because every shipped app takes the studio path.
What it established and the studio keeps:

**The draft model is mounted above the surface switch** (`config/config-context.tsx`). `App`
unmounts Config like every other screen, so the configuration is read once in a
`ConfigProvider` that Config and the Agents surface's policy panel both read, and a draft
survives a trip to another surface.

**Nothing polls.** One `config.get`, then `config.changed`; a push whose revision is one the
screen already holds is its own write coming back and is dropped.

**What the surface cannot soften.** Nothing in either document is redacted in Edit YAML:
`config.get` hands over the bytes, SSH hosts and command lines included, because an editor
of a file has to show the file and a redacted `text` written back would destroy what it hid.

**Where field labels come from.** The daemon sends each field's label, tier, group and help on
the form schema (protocol 2.35, `packages/protocol/src/config-presentation.ts`), so every
client draws the same settings; the app falls back to the same table for an older daemon.
`config.get` still sends the flat schema description to a client that does not pass
`flatSchema: false`, which today's app does, until the next protocol major removes it.

## Agents write (as built, v0.5.0)

**A grant is edited in the sidecar, never in the YAML** (#176, ADR 0009). The Agents
surface's cards carry one action, **Permissions**, which opens that agent's policy as an
inspector beside them. It shows the whole effective policy in evaluation order: the
configured rules first, **read-only** — they are `orrery.config.yaml`'s, a person curated them,
and nothing machine-written rewrites a hand-curated array, so the panel links to the Config
form instead — then the sidecar's written grants, which are editable, and last **Orrery's
defaults**, the floor `@orrery/agents` appends when the config left `default:` unset (#140).
The defaults are a read-only group of their own with no link out of it: they are not a
document, there is no file behind them and `config.set` cannot address them, so the way to
change them is to write a fallthrough in the config, which opts out of them entirely. The
Config surface's read-only view groups the same three layers the same way. A grant can be
removed, narrowed or widened (kind, path, path prefix, scope, title pattern), or added by
hand, in which case it is stamped with the time and with `grantedFor: "added by hand in the
app"` so a reader of the diff can tell it from one a run wrote.

**Remove is a quiet button and does not ask.** Like every other control on a grant it edits
the draft: the grant leaves the list, the save bar counts the change, and the file is
untouched until **Save**, with **Discard** as the way back until then. So the commit is Save,
the one act here with no way back, and a confirmation on Remove would be a second commit in
front of it. It is the default tone, as **Release** is at rest: it was red on every grant,
which was saturation no status put on a resting screen, and the danger tone belongs to the
control that commits a destructive act rather than to one that drafts it.
`policy-editor.test.tsx` holds the panel to no danger tone at rest, and to a Remove that
sends nothing until Save.

**A removed grant does not take focus with it.** When the grant holding focus leaves the list
— its own Remove, or a re-read that no longer has it — focus moves to the next grant's
**Remove**, the previous one's if it was the last, or **Add a grant** when none is left. It is
the claims list's rule, from the same `focusAfterLeaving` (`renderer/src/ui/`), and focus a
person has already moved elsewhere stays where they put it. A grant is keyed by when it was
added rather than by its place (`grantKeys`), so the grants after a removed one keep their
rows and the one that slides into the gap is the control focus lands on.

**It is the Config surface's draft model, mounted elsewhere.** The panel lives in
`renderer/src/config/` and reads the app's one feed through `ConfigProvider`: the same
`expectedRevision`, the same `CONFIG_STALE` conflict with **Reload**, the same rule that a
refused write keeps the draft — and, since the model is above both screens, closing the
panel keeps the grant edits rather than discarding them. There is no "discard these?" warning
on **Close** because there is nothing to discard: the draft outlives the panel, and
`policy-editor.test.tsx` closes it and reopens it to keep that true.
A save sends the whole sidecar as `config.set { document: "permissions", text }` — `patch`
edits a YAML document in place and this one is JSON — and the daemon canonicalises the key
order, so a client compares **revisions, not bytes**. The panel never writes a `default`: the
sidecar has no fallthrough, because answering one prompt must not change the answer to every
other one, and a document carrying one is refused rather than stripped.

**The draft is the edited agents' rules, not a copy of the sidecar.** The daemon writes this
file on every "allow always", so a draft that held the whole document would put back a stale
copy of every other agent's grants on Save. The draft holds each agent a person edited, with
the rules the file had for it when the first edit was made (`policy-model.ts`). Save composes
those agents onto the file as it is now and sends the revision of that document; a
`CONFIG_STALE` there is answered by reading the file again and composing again, twice at most,
before the bar says so. Only a change on disk to an agent the person also edited is a conflict:
Save then sends nothing and the bar names the agent and offers **Reload**, which keeps the
edits and takes the file as what they were made against, so the Save after it writes them.
What is typed while a save is out stays in the draft, and **Discard** waits for the write,
which cannot be called back.

**The round trip is lossless or it is refused.** A key this app does not recognise — on a
rule or inside a match — is written back after the ones it does, so an edit to one row
cannot quietly delete a field a newer daemon put on another. A document whose `version` is
not 1, a rule that is not an object, one with no `match`, or one naming a decision outside
`PERMISSION_DECISIONS`, is a file the panel says it **cannot edit here** and points at the
Config surface's raw view — the same state unparseable text gets, because guessing at a
repair and writing it back is the one thing a file this security-relevant must not do.

**Allow-always lands here without a second path.** When a run answers "always", the daemon
writes the sidecar and pushes `config.changed`; the panel is on the same hook every Config
screen is, so the rows re-read themselves. A draft open at the time keeps the new grant: one
for another agent is saved with the draft, and one for the agent being edited is the conflict
above rather than something Save quietly removes. A card's "always" that the daemon *refused* to
derive a rule from says so on the Attention surface rather than promising anything
(`alwaysOutcome`, #221) — the panel then simply has nothing new to show, which is correct.

**Releasing a claim** (#88) is the surface's other write, and it **confirms inline, as a
second state of the row** — the palette's destructive-row pattern above, on a list row. At
rest each claim carries a quiet **Release** in the default tone, named for the work item's
title; one the daemon would refuse is the same button disabled with the reason on it. Pressing
it *arms* the row: the row takes the danger tone, the control becomes **Keep** and **✕ Confirm
release**, and the row grows into its declared two-line variant to say, under itself, what
releasing does — "*title* goes back to the scheduler. *run* loses its claim on it, and another
run may claim it", subject first and ids in mono. Nothing has been sent. Keep is first and
takes focus, so a second `Enter` keeps the claim; Confirm leads with `✕`, names the work item
and is `aria-describedby` the consequence, and the pair is a `group` named as the question.
Keep, `Esc` (the armed row is on the transient layer stack, so the one global `Esc` unwinds it),
focus leaving the row and arming another row all disarm it — one row asks at a time — and the
first two hand focus back to Release. It was a confirmation `Menu` until the design-conformance
review, which found the three things a popover over a list gets wrong here: the consequence was
in an item's eyebrow-styled `hint`, so an uppercase line wider than the window; the destructive
item was first and focused on open, so Release then `Enter` released; and the question was asked
in a layer over the list rather than on the row it was about. The palette's **Release claim on**
row is the Plan surface's in every respect — one `releaseCommand` words both, the work item by
its title and its token, `tone: "danger"`, a `confirm`.
There is no **Force release** here — `--force` takes an item from a run that could still
resume, which has no undo and stays a CLI act. Nothing pushes for a release (it journals no
event), so the claims are re-read once after the call, and the result's `note` — what releasing
did *not* fix, since a dead run's log never moves on — is announced into the app's one live
region and left on the row, in the same two-line variant, or under the section's heading once
the re-read has taken the row away. When that row leaves holding focus, focus moves to the next
row's Release — the previous row's if it was the last, the section itself if the list is now
empty — while focus a person has already moved elsewhere stays where they put it, and a refused
release keeps its row and its focus.

**And one control that is not there: retrying a handshake from the card.** No method drives
the daemon's handshake retry — `agents.ping` probes an agent and records a result, it does
not reschedule anything — and `AgentView` carries the last attempt, the round trip and the
consecutive failure count but no next-attempt time, so a card could offer neither the retry
nor the countdown beside it without inventing both (RULES.md rule 12).

**And one number that does not exist.** #176 asked for "the auto-approval count explained".
Nothing in Orrery counts auto-approvals: `decidePermission` is evaluated per tool call and no
running total is kept, on the wire or off it. The panel says so in words rather than tallying
anything client-side (RULES.md rule 12), which is also why `AgentHealthCardProps` has no
`policy` field.

## What the design assumes Orrery can provide

Everything in these screens maps to something described in the Orrery model: events, steps,
attempts, artifacts and versions, run trees, gates and their option lists, permission asks,
work items and their dependencies, risks with likelihood and impact, decision matrices with
criteria and weights, scheduler classifications and explanations, the journal, hosts, agents,
roles, policies and claims.

Three things the mockups show that the described model does **not** obviously supply. Each is
called out on the screen that needs it so nobody implements a placeholder by accident:

1. **Progress percentage for a run.** The run tree shows an indeterminate meter, not a
   percentage, because a workflow graph with loops and conditional branches has no well-defined
   completion fraction. If Orrery can produce an expected step count per workflow, this becomes
   a determinate meter; until it can, it stays indeterminate by design.
2. **Estimated time remaining.** Not shown anywhere. Deriving it would need historical step
   durations per workflow node, which the event log could supply but which is not part of the
   described model. Elapsed time is shown instead.
3. **Agent cost or token usage.** Not shown in the step detail. ACP does not necessarily carry
   it. Since 0.9.0 an `agent.update` records the cost an agent reports for its session, an
   estimate and often absent (#1402). The run board's **Usage** sums it over the run's own
   sessions (#1820): `~$0.42 (agent estimate)`, with how many sessions are not counted and whether
   child runs are left out, "not reported" when none did, and "unavailable" from a daemon older
   than 2.165 or for a run with too many reports to read. Since 0.12.0 the update also records the
   session's token totals (#345), which the Claude and Codex routes report and an ACP agent does not,
   and Usage adds them: `1.2M tokens in, 34K out`, cached input included, with "at least" when a
   session's own totals leave work out. In the step detail it would belong in the header beside
   duration, and the layout leaves room for exactly one more metric there.

One thing the model *did not* supply and the daemon now derives on read: an open decision has
no stored `result` until somebody evaluates or decides it, so `decisions.list` computes the
matrix's recommendation through core's `evaluateDecisionMatrix` and flags it
`resultIsPreview: true` (#173). The renderer labels it as a preview; nothing is written, and a
matrix core refuses to evaluate has no preview rather than an error.

### Reconciliation after transport reattachment

The preload connection snapshot includes a monotonic `generation`, advanced for each
successful store-wide subscription attachment. Data hooks observe it independently of the
five-second visible connection delay: even a hidden outage can lose a terminal transition or
an input request. Runs, Attention, Agents, expanded run details, the timeline and step output
reconcile their snapshots at this boundary. Ordinary notifications still update individual
objects without polling lists. Pending initial and resolving reads retain newer pushes;
answered requests are tombstoned until the next read generation so stale reads cannot reopen
them. This signal is local IPC metadata and changes neither protocol nor store formats.
