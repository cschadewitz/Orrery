# ADR 0016 — Agent-designed UI: a view is a declarative spec over two closed catalogs

**Status:** accepted (incubating behind the `agent-ui` flag, #1963; lands through the held branch
`feature/agent-ui`)

Number 0014 is the coordinator agent's record (#1877); 0013 and 0015 are taken by records on open
branches that are not on `main` yet. This one takes 0016 so none collide.

## Context
Every screen in Orrery ships with the app, and the information architecture says so on purpose:
"No dashboard. There is no screen of aggregate charts"
(`docs/design/10-information-architecture.md`). A person who wants a different cut of their work
(what is running, one plan's board, what one workflow did this week) has no way to get it.

The daemon's coordinator agent (#1875) can be asked for one. Whatever an agent writes is
untrusted input, the coordinator included: what it read (run output, artifacts, workflow text
from a repository, another daemon's answers, memory) was written by something else and may be
trying to steer it. A view therefore cannot be code, cannot carry data, and cannot hold
authority. The design must not depend on a model resisting an instruction.

## Decision
- **A view is data, never code.** A view spec is one versioned JSON object, at most 64 KiB: a
  tree of components from a closed catalog (10 kinds in v1: `stack`, `grid`, `section`, `note`,
  `stat`, `status-counts`, `bar-list`, `table`, `list`, `key-value`), bound by name to typed,
  read-only data sources from a second closed catalog (12 in v1, each a projection of an
  existing read model: runs, steps, inputs, agents, claims, plans, plan items, schedule,
  workflows). There are no expressions, templates, styles, class names, HTML, URLs, images,
  scripts, inputs, buttons or links. The schemas are strict zod objects in `@orrery/protocol`:
  a key a schema does not name is an error, so nothing passes through.
- **One validator, three callers.** `validateUiSpec` is pure and imports nothing from Node. The
  daemon runs it before a spec is stored and again when it is read, the app runs it before
  anything is drawn, and the CLI runs it for a person. It enforces the limits (bytes, nodes,
  depth, bindings, columns, rows, string lengths, note count), refuses control, bidi-override
  and zero-width characters, and answers a bounded list of `{path, code, message}` issues an
  agent can act on.
- **Pluggable by registry.** A component kind or data source is a definition in
  `@orrery/protocol` plus exactly one implementation per host (a React component in the app, a
  resolver in the daemon), and tests hold the definitions and implementations equal. Adding
  one is a catalog entry, an implementation, a fixture and an additive spec minor. A reader
  that does not know a kind draws a placeholder for that node; a daemon that does not know a
  source answers `unavailable`. `spec.major` must match or nothing is drawn.
- **The daemon resolves data as the viewer.** A spec holds named queries, not data.
  `ui.data.query` answers the bindings of a stored, validated revision by calling each source's
  underlying method through the guarded method table on the caller's own invocation, so the
  operation check and the scopes are exactly those of a direct call. A caller cannot send a
  source or params of its own. A source the caller lacks the permission for answers
  `forbidden`; a run or plan outside the caller's scope answers `not-found`, as a missing one
  does. Aggregates count the caller's own rows. No source reads event text, agent output,
  artifact bodies, configuration, secrets, memory or host telemetry in v1, and no field is
  invented (no percentage complete, no ETA, no cost).
- **An agent proposes; only a person keeps.** Views and their revisions are journaled, one
  append-only log per view under `<store>/ui-views/`, in the shape of the memory journal (ADR
  0012): no store epoch change and no SQLite migration. A view has one owner, the principal it
  was saved for, taken from the credential and never from params; another principal's view
  answers as one that does not exist. A view is a draft until a person keeps it. A revision
  saved through a tool surface is recorded as agent-authored and never becomes current by
  itself. Keeping, switching revision, pinning, renaming and deleting are the person's own
  calls in the app and are not tools. No save moves the current revision, a person's own
  included (#1967): only `ui.views.activate` does. A tool surface says it is one on the save
  (`surface: "tool"`, set by the surface's adapter and never by the model), because the daemon
  cannot tell an adapter in another process from the person's client by its credential. The
  marker can only lower what the record claims, and a credential that holds `ui.write` is the
  principal either way, so it is provenance and not a permission.
- **A capability of the coordinator, not a second agent.** The `ui` tools are entries in the
  shared operator tool registry (`packages/protocol/src/operator-tools.ts`, #1878): read the
  catalog, validate a spec, list and read views, read feedback, propose a draft or a revision.
  No tool returns resolved data, and `ui.data.query` is not a tool, so a view is not a read
  channel for the agent that wrote it. Any outside MCP client whose credential holds the
  permission gets the same tools.
- **Two permissions.** `ui.read` (catalog, validate, list, get, data query, feedback list) and
  `ui.write` (save, activate, pin, unpin, rename, delete, feedback add and resolve). Both join
  the owner preset only while the flag is on, as the memory grants do, because a release from
  before them refuses a credentials file naming a permission it does not know. Neither is ever
  in the bounded `client` preset. Every write is audited as a mutation.
- **No agent-authored code in this story.** Custom visualization, if it is ever wanted, is a
  later phase behind its own flag (`agent-ui-sandbox`), reviewed as its own trust boundary: a
  sandboxed frame on an isolated origin with its own strict content security policy, no
  preload, Node or network, and data passed in only by message. It needs a deliberate change
  to the renderer's policy, which is one reason it does not ride along here.
- **v1 reads and navigates.** A row links to its own object through the app's route table,
  built from typed ids the daemon returned, never from a string in a spec. A view cannot
  cancel, answer, publish or launch anything.
- **Dark until promoted.** Everything is behind the incubating flag `agent-ui`
  (`packages/core/src/features.ts`). With the flag off a daemon lists no `ui.*` method, creates
  no `ui-views` directory, and the app shows seven surfaces as today. Protocol minors 2.140 to
  2.149 are reserved for the work; clients find it by method name in `hello.methods`, never by
  minor.

## Threats and where each is answered

| # | Threat | Mitigation |
| --- | --- | --- |
| 1 | Script or markup execution in the app | A spec is validated JSON over a closed catalog with strict schemas. Spec strings become text nodes or a `title` only. A guard test fails the build on `dangerouslySetInnerHTML` or a spec-derived `href`, `src`, `style` or class name in the renderer folder. The page's content security policy is unchanged. |
| 2 | Reaching Node, Electron or the preload | The renderer stays sandboxed with context isolation. The only new bridge calls are typed `ui.*` requests to the focused daemon. No webview, no iframe. |
| 3 | A view widens what its viewer can read | Bindings are resolved per call by the daemon, as the caller, through the guarded method table. A table-driven test compares every source's rows with the caller's own direct call for each preset and for scoped credentials. |
| 4 | Existence leaks through a view | A run or plan outside the caller's scope answers `not-found`, the same as a missing one. Another person's view answers as not found. |
| 5 | The agent reads data through its own view | No tool returns resolved data. `ui.data.query` is not in the tool registry. Feedback text is the person's own words. |
| 6 | Secrets or protected text in a view | Sources project structured read models through field allowlists. A canary test plants secrets in event text, agent output, artifacts and configuration and asserts none appears in any result. |
| 7 | Prompt injection makes the agent build a phishing view | The catalog has no input, form, button, link, image or dialog. Agent prose is a `note`: short, plain, labelled as the author's, never linkified, never in a status, accent or danger tone. Orrery's frame around a view cannot be drawn by a spec. |
| 8 | Spoofing Orrery's own chrome or text | Strings are NFC and refuse control, bidi-override and zero-width characters. Ids are drawn only from typed ids the daemon returned. A view's name never reaches the title bar, Attention, the waiting count or a notification. |
| 9 | Injection causes a view to be created or changed at all | Through the coordinator, proposing is an approved action, once per view, rendered from structured arguments. A turn nobody asked for cannot propose. A proposal never replaces the current revision, pins or deletes. |
| 10 | A view that acts | v1 has navigation only, from typed ids. |
| 11 | Data leaving the machine | Nothing in a spec can name a URL to load, and the content security policy forbids remote images, scripts and connections. A URL in a note is text. |
| 12 | Render load from a huge or pathological spec | Limits checked at save and again before render: 64 KiB, 200 nodes, depth 8, 16 bindings, 8 columns, 100 rows, bounded strings. Per-node error boundaries. |
| 13 | Query load | Only stored bindings can be queried. Row and byte caps a binding and a result, a per-principal rate limit, coalesced refresh in the client, quotas on views, drafts and revisions. |
| 14 | Validator bypass or parser tricks | Strict schemas, one shared pure validator, a property test that it never throws, hostile fixtures. The app never trusts that the daemon validated. |
| 15 | A stale or newer spec drawn wrongly | `spec.major` must match. An unknown minor or kind draws a placeholder for that node. Nothing is guessed. |
| 16 | Storage growth or retained text after delete | Quotas, draft expiry, and a purge by rewrite that says what cannot be purged. |
| 17 | A less trusted daemon serving specs to the app | The app validates before it draws and draws only catalog components, so the worst a hostile daemon's spec can do is what any valid spec can. |
| 18 | People approving cards unread | One short card per view, specific about what the view reads. |

Not covered: a note can still say something false, within 600 plain, labelled characters, and a
person can still keep a badly designed view. Neither can make Orrery do anything.

## Landing mode
AGENTS.md rule 7 makes `main` behind an incubating flag the default and allows a feature branch
only when work cannot safely ship dark. On the technical test this work can ship dark. **The
owner chose the held branch `feature/agent-ui`, with the flag registered as well**, for three
reasons: the design reverses a stated product decision and adds a surface and a glyph to the
design system, whose bundled symbol face and `semantics.json` ship in every build; rendering
agent-written UI is a new trust boundary a reviewer should see whole before any of it ships;
and the second phase stacks on coordinator work that is not on `main` yet. The pull requests
are the same either way: small, stacked, `release:none`, fragments in
`changelog.d/incubating/agent-ui/`, so the branch can land with the flag still off and a
separate promotion (#1978) turns it on.

## The owner's answers to the open decisions
Decision 1 is the owner's own choice. The others are the design's recommended answers, which
the work proceeds on; a later answer from the owner amends this record.

| # | Question | Answer |
| --- | --- | --- |
| 1 | How it lands | The held branch `feature/agent-ui`, with the incubating flag `agent-ui`. Chosen by the owner. |
| 2 | Where views live | An eighth surface, Views, shown only when the focused daemon lists the methods, with an amendment to the "No dashboard" paragraph that travels with the surface (#1971). |
| 3 | Whether an agent's draft needs an approval card | Yes, once per view; later revisions from the same thread are covered. |
| 4 | Whether the agent may write prose in a view | Yes: short plain notes, labelled as the author's, at most 600 characters and 6 a view. |
| 5 | Whether v1 stays read and navigate | Yes. Operations from a view are decided after the second phase (reserved minor 2.146). |
| 6 | Whether agent-authored code is wanted | Not in this story. |
| 7 | Whether outside MCP clients get the ui tools | Yes, under `ui.read` and `ui.write`. A proposal from one is a draft for the credential's own principal. |
| 8 | Which data a view may show in v1 | Structured read models only. No event text, agent output or artifact bodies. |

## Consequences
+ The worst a spec can do is draw a misleading read-only screen from catalog components: there
  is no script, markup, remote load, control or action to reach.
+ A view cannot widen access: every number is a bound read answered for the person looking.
+ The same spec can be drawn natively elsewhere later, since it has no CSS, pixels or web
  concepts and data arrives as typed rows. The fixtures under
  `packages/protocol/fixtures/agent-ui-v1/` are the contract another renderer reads.
+ No store format change: the view journal is a new directory an older Orrery never opens.
− A fourth persistence shape beside run events, plan documents and the memory journal.
− A closed catalog means a view can only show what someone added a component and a source for;
  each addition is a protocol minor.
− "No dashboard" becomes "Orrery ships no dashboard; a person may keep views they asked for",
  which the information architecture has to say precisely (#1971).
− A method that calls other guarded methods from inside a guarded call (#1968) is a new
  internal path that must stay equal to a direct call, and is held so by a test.
