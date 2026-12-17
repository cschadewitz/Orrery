# ADR 0016 — Agent-designed UI: a view is a declarative spec over two closed catalogs

**Status:** accepted (landed on main from the held branch `feature/agent-ui` in #2246 behind the
incubating `agent-ui` flag, #1963; experimental since #1978)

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
- **An unknown kind never reaches a renderer unvalidated.** The validator has two modes and
  both are strict. A writer (the daemon at save, `ui.views.validate`, the CLI) refuses a spec
  whose `spec.minor` is newer than its own, and refuses any kind its catalog does not name
  (`unknown-kind`). A reader (the app) may ask for the newer-minor mode, and only a spec that
  states a newer minor gets it: the validator itself replaces each node of an unknown,
  well-formed kind with a bounded placeholder node that holds the node's id and the kind's
  name and nothing else. The node's props and children are dropped before any schema or
  component sees them, a malformed kind is still an issue, and every node of a kind the
  reader does know is held to its strict schema as before. The renderer draws only what the
  validator returned, so the worst an unknown kind can do is a labelled gap.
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
  answers as one that does not exist. A view is a draft until a person keeps it. No save
  moves the current revision, whoever makes it. Proposing and keeping are different grants,
  checked by the daemon on every call ("Authority" below): a caller that may only propose
  cannot keep, switch revision, pin, rename, delete, comment or read a view's data through
  any method, and the daemon records who wrote a revision from the call it verified, never
  from the request.
- **A capability of the coordinator, not a second agent.** The `ui` tools are entries in the
  shared operator tool registry (`packages/protocol/src/operator-tools.ts`, #1878): read the
  catalog, validate a spec, list and read views, read feedback, propose a draft or a revision.
  No tool returns resolved data. The tool list is a convenience, not the boundary: the same
  tools are offered to an outside MCP client only on a credential that holds the proposer's
  grants and not the owner's, and what that credential cannot call is decided by the daemon's
  operation table, not by which tools exist.
- **Four grants, two authorities.** `ui.read`, `ui.propose`, `ui.manage` and `ui.data.read`
  ("Authority" below). All four join the owner preset only while the flag is on, as the memory
  grants do, because a release from before them refuses a credentials file naming a
  permission it does not know. None is ever in the bounded `client` preset. Every write is
  audited as a mutation.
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

## Authority: who may propose, who may keep, who may look

The line between an agent's proposal and a person's decision is an authorization rule of the
daemon's guarded method table (`OPERATIONS`, deny by default), not a property of a tool list.

| Grant | Methods | What it is |
| --- | --- | --- |
| `ui.read` | `ui.catalog`, `ui.views.validate`, `ui.views.list`, `ui.views.get`, `ui.feedback.list`, the `ui.changed` notification | What a designer needs: the registries, the validator, the principal's own views as specs and history, and the comments on them. Never a row of data. |
| `ui.propose` | `ui.views.save` | Add a draft, or a revision that waits as a view's latest. It may name open comments as addressed, which resolves none. |
| `ui.manage` | `ui.views.activate`, `ui.views.pin`, `ui.views.unpin`, `ui.views.rename`, `ui.views.delete`, `ui.feedback.add`, `ui.feedback.resolve` | The person's own decisions and words: which revision they see, what is kept, what a comment says and when it is dealt with. |
| `ui.data.read` | `ui.data.query` | Have the daemon resolve a stored revision's bindings. Checked at the outer method; each binding is then checked again under its own source's grant and scope, as the caller. |

- **Proposer authority is `ui.read` and `ui.propose`, and nothing else of the four.** Two
  kinds of caller have it. One is a credential issued with exactly those grants (for the same
  principal as the person, so its drafts appear among their views): what an outside MCP client
  is given. The other is the coordinator's gateway, whose calls run as the thread owner's
  credential narrowed to the coordinator's own allowlist (ADR 0014); that allowlist may hold
  `ui.read` and `ui.propose` and never `ui.manage` or `ui.data.read`. For either caller the
  guard refuses every `ui.manage` method and `ui.data.query` with `AUTH_FORBIDDEN` and audits
  the denial, whether or not a tool for the method exists.
- **Owner authority adds `ui.manage` and `ui.data.read`.** The owner preset holds all four
  while the flag is on. It is what the person's own clients (the app, the CLI) call with.
- **Authorship is read from the verified call.** The transport authenticates a credential and
  the guard binds the principal, the credential id and the route (HTTP, socket, or the
  coordinator's gateway) to the invocation where no request field can reach them. The view
  service records a revision as a `person`'s only when that binding holds `ui.manage` and the
  call did not come through the coordinator's gateway. Every other save is recorded as an
  `agent`'s, with the credential id it came through. `ui.views.save` has no field that names
  an author, a surface, a route or a thread, and its strict schema refuses one.
- **A thread is bound only by the gateway.** A revision belongs to a coordinator thread when
  the gateway's own session binding named that thread for the call. Nothing an HTTP or socket
  caller sends can name one, so the thread a view lists under, and filters by, is never a
  caller's claim.
- **The service checks again.** Below the guard, the view service refuses a lifecycle change
  or a comment from a call that does not carry owner authority, and records those events as
  the person's only then. The journal's reducer already refuses an agent-authored event that
  is not a draft or a revision.
- **What the daemon cannot verify, it does not claim.** A caller that holds the owner's own
  credential is the owner as far as any check can tell, here as for every other method. So an
  Orrery tool surface does not propose with one: the MCP operator adapter offers
  `propose_ui_view` only on a credential that lacks `ui.manage`.

### What an approval covers

Through the coordinator a proposal waits on an approval card (ADR 0014's action gate). The
card is drawn by the daemon from the validated spec, and names the view's title and its
**read set**: each data source the spec binds, the grant that source reads under, and the run,
plan or workflow a binding is pinned to, if any.

An approval covers later revisions of that view only while all of these hold. Otherwise the
next proposal is a new card:

- The revision comes from the same thread, as the gateway's session binding names it.
- Its read set is within the approved one: no source the card did not name, and no binding
  pinned to another run, plan or workflow, or unpinned where the approved binding was pinned.
  Changing layout, text, limits, or a filter that only selects among an approved source's rows
  stays covered.
- The approver's credential is still in force and still holds `ui.propose`. The gateway reads
  it again on every call.
- The view still exists. A new view is always a new card.

The comparison is the daemon's, over the stored revision it approved and the validated spec
it is handed. Nothing in a request, and no account a tool gives of itself, is evidence that an
earlier approval applies. A mandate may cover proposals as ADR 0014 defines; a turn nobody
asked for cannot propose. The gate is #1974; until it lands the coordinator's allowlist holds
no `ui.*` grant and the coordinator can propose nothing.

## Threats and where each is answered

| # | Threat | Mitigation |
| --- | --- | --- |
| 1 | Script or markup execution in the app | A spec is validated JSON over a closed catalog with strict schemas. Spec strings become text nodes or a `title` only. A guard test fails the build on `dangerouslySetInnerHTML` or a spec-derived `href`, `src`, `style` or class name in the renderer folder. The page's content security policy is unchanged. |
| 2 | Reaching Node, Electron or the preload | The renderer stays sandboxed with context isolation. The only new bridge calls are typed `ui.*` requests to the focused daemon. No webview, no iframe. |
| 3 | A view widens what its viewer can read | Bindings are resolved per call by the daemon, as the caller, through the guarded method table. A table-driven test compares every source's rows with the caller's own direct call for each preset and for scoped credentials. |
| 4 | Existence leaks through a view | A run or plan outside the caller's scope answers `not-found`, the same as a missing one. Another person's view answers as not found. |
| 5 | The agent reads data through its own view | `ui.data.query` needs `ui.data.read`, which no proposer credential holds and the coordinator's allowlist never includes, so the guard refuses the call itself. Separately no tool returns resolved data. Feedback text is the person's own words. |
| 6 | Secrets or protected text in a view | Sources project structured read models through field allowlists. A canary test plants secrets in event text, agent output, artifacts and configuration and asserts none appears in any result. |
| 7 | Prompt injection makes the agent build a phishing view | The catalog has no input, form, button, link, image or dialog. Agent prose is a `note`: short, plain, labelled as the author's, never linkified, never in a status, accent or danger tone. Orrery's frame around a view cannot be drawn by a spec. |
| 8 | Spoofing Orrery's own chrome or text | Strings are NFC and refuse control, bidi-override and zero-width characters. Ids are drawn only from typed ids the daemon returned. A view's name never reaches the title bar, Attention, the waiting count or a notification. |
| 9 | Injection causes a view to be created or changed at all | Through the coordinator, proposing is an approved action rendered from structured arguments. An approval covers later revisions only from the same verified thread and only within the read set the card named; a new source or a wider one is a new card. A turn nobody asked for cannot propose. A proposal never replaces the current revision, pins or deletes, because the proposer's grants do not reach those methods. |
| 10 | A view that acts | v1 has navigation only, from typed ids. |
| 11 | Data leaving the machine | Nothing in a spec can name a URL to load, and the content security policy forbids remote images, scripts and connections. A URL in a note is text. |
| 12 | Render load from a huge or pathological spec | Limits checked at save and again before render: 64 KiB, 200 nodes, depth 8, 16 bindings, 8 columns, 100 rows, bounded strings. Per-node error boundaries. |
| 13 | Query load | Only stored bindings can be queried. Row and byte caps a binding and a result, a per-principal rate limit, coalesced refresh in the client, quotas on views, drafts and revisions. |
| 14 | Validator bypass or parser tricks | Strict schemas, one shared pure validator, a property test that it never throws, hostile fixtures. The app never trusts that the daemon validated. |
| 15 | A stale or newer spec drawn wrongly | `spec.major` must match. An unknown minor or kind draws a placeholder for that node. Nothing is guessed. |
| 16 | Storage growth or retained text after delete | Quotas, draft expiry, and a purge by rewrite that says what cannot be purged. |
| 17 | A less trusted daemon serving specs to the app | The app validates before it draws and draws only catalog components, so the worst a hostile daemon's spec can do is what any valid spec can. |
| 18 | People approving cards unread | One short card per view, specific about what the view reads, and a new one whenever a revision would read more. |
| 19 | An agent passes as the person: keeps its own proposal, writes or resolves a comment, or claims an author or a thread | Keeping, pinning, renaming, deleting and commenting need `ui.manage`, which a proposer does not hold; the guard refuses and audits. The author and the thread of a revision are recorded from the verified call (credential, grants, route, the gateway's session binding), and the request has no field for either. |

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
| 3 | Whether an agent's draft needs an approval card | Yes. One card covers later revisions of that view from the same verified thread while they read nothing the card did not name; a revision that adds a source or widens one needs a new card ("What an approval covers"). |
| 4 | Whether the agent may write prose in a view | Yes: short plain notes, labelled as the author's, at most 600 characters and 6 a view. |
| 5 | Whether v1 stays read and navigate | Yes. Operations from a view are decided after the second phase (reserved minor 2.146). |
| 6 | Whether agent-authored code is wanted | Not in this story. |
| 7 | Whether outside MCP clients get the ui tools | Yes, on a credential that holds `ui.read` and `ui.propose` and not `ui.manage`. A proposal from one is an agent-authored draft for the credential's own principal, and that credential cannot keep it, comment on it or read its data. |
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
− An outside agent needs a credential of its own to propose. The owner's credential is not a
  proposer's, so `orrery mcp` run with it offers the ui reads and no `propose_ui_view`.
