# Agent-designed views

The Views surface as built: where a person's own views live, the frame Orrery draws around
one, and the two ways of looking at one closely, Comment and Compare. It is incubating behind
the daemon's `agent-ui` flag (#1963, [ADR 0016](../adr/0016-agent-designed-ui.md)). What a
view is made of, and the limits and the security model, are in
[AGENT-UI.md](../AGENT-UI.md); this page is the surface.

The rule underneath all of it: **inside the frame is what somebody asked for; the frame, and
every choice, is Orrery's and the person's.** Nothing a spec says reaches the frame, the
chrome, a control or a sentence the app speaks.

Code: `packages/app/renderer/src/views/` is the surface, `renderer/src/agent-ui/` draws a
spec, and `src/main/ui-binding.ts` is the main process's half of the connection fence.
`60-implementation.md` ("The Views surface") has the implementation notes.

## Where it is

Views is the eighth surface, glyph `◰`, last in the rail at `⌘8` (Mod+8), so no existing
shortcut moved. It exists only while the focused daemon lists `ui.views.list` in
`hello.methods` (`surfacesFor` in `chrome/surfaces.ts`). The rail, the shortcut, the palette
source and the route's notice all read that one answer. Against any other daemon the app has
its seven surfaces and nothing that hints at an eighth. The list of methods survives a
disconnect, so the surface stays while its daemon is away and shows what it last knew.

| Way in | Opens |
| --- | --- |
| The rail, or `⌘8` | The surface, on the list |
| `orrery://view/<id>` | That view, on the revision its owner sees |
| `orrery://view/<id>?rev=<n>` | That view, looking at revision `n` without using it |
| The palette | A person's **pinned** views only. Pinning is how a person says a view is one they come back to. |

A link to a view opened against a daemon that does not offer views says so and opens nothing.

A view's name is drawn in the list, the header and the frame, and is offered to the palette.
It is never put in the title bar, the waiting count, Attention or an OS notification.

## The layout

A split. The list of the person's views is on one side: **Pinned**, then **Drafts**, then the
rest. The open view is on the other, across a pane splitter. The list scrolls in its own
column and the open view in its own.

A list row is one line. A row with something waiting is the declared two-line variant, with
the label under the name:

| Label | Means |
| --- | --- |
| `agent draft` | A draft an agent saved, not kept |
| `draft` | The person's own draft, not kept |
| `agent proposal`, `proposal` | A kept view with a newer revision waiting |

The header is the chrome's. The view's name and id token are a crumb, whose menu has Copy
link and Copy id. The controls beside it:

| Control | Does | Calls |
| --- | --- | --- |
| **Revisions** | Look at any revision the view holds | a read |
| **Use this revision** | Make the revision on screen the one the person sees | `ui.views.activate` |
| **Keep** | Keep a draft | `ui.views.activate` |
| **Pin**, **Unpin** | Pin, which also keeps a draft | `ui.views.pin`, `ui.views.unpin` |
| **Comment** | Turn Comment on or off | a read |
| **Compare** | Draw another revision beside this one | a read |
| More ▸ **Rename** | Edit the title, with a Cancel | `ui.views.rename` |
| More ▸ **Delete** | Arm the confirmation on the view's row | `ui.views.delete` |

The app has no call for `ui.views.save`. It cannot author a spec.

## The frame

The open view is drawn in a `ViewFrame`. Its head is the view's name and one line of facts,
each a unit: "Designed by the coordinator", "revision 2", "data as of 14:02:31". The author is
the one the daemon recorded from the verified call: "you", "the coordinator" for a save
through the daemon's coordinator gateway, "an agent" for any other proposer, "Orrery" for the
system. It is never read from the spec. The data time is absolute.

Under the head, a bar says what is on screen when it is not simply the kept, current
revision:

- "Draft from an agent, not kept. It is removed on *date* unless you keep it."
- "Proposed revision 3 from an agent. You see revision 2 until you use this one."
- "An agent proposed revision 3. Choose it under Revisions to look at it."

**Looking is never choosing.** Choosing a revision under Revisions previews it. Which revision
the person sees elsewhere moves only when they press **Use this revision** or **Keep**.

## What is inside the frame

`RenderView` draws the spec, in this order:

1. **Read.** `readSpec` measures the raw value against the render budget, then runs
   `validateUiSpec` as a reader. A spec that fails draws one fixed state ("This view cannot be
   shown", "This view is too large to show", or the one for a spec version this app does not
   read) and nothing of its own: not its title, not a node.
2. **Walk.** Each node is looked up in the registry by its kind, by own key. A kind that is
   there is drawn by its one component. A kind that is not draws the placeholder.
3. **Contain.** Every node is inside its own error boundary, keyed by its id. A block that
   throws costs that block.

The placeholder is one fixed sentence per reason, the app's own:

| Reason | Says |
| --- | --- |
| A kind this app does not know | "This version of Orrery cannot draw this kind of block." and the kind's name in mono |
| A block that threw | "This block could not be drawn." |
| A block past the budget | "This block is past what one view may hold, and is not drawn." |

What the rules ask of a view, and how it is met:

- **A status is a glyph and a word** (RULES.md rule 3). A status chip is drawn only from a
  bound field of type `status`. Status words in a note or a label are prose.
- **An id is an `ObjectId`.** It is drawn only from a typed id the daemon returned. A row
  opens its object through the route table (`agent-ui/links.ts`): a run, a gate, a work item,
  an agent or a workflow. An id with no route (a step, a plan) is drawn as an id and is not a
  control. A node of a graph opens on `Enter` and from the line under the drawing: a work item
  of a dependency graph, and in a workflow graph the step a run made at the node, or the node
  in the workflow viewer where no run is shown or the run made none. Which run or workflow that
  is comes from the daemon's answer (`subject`), never from the spec. A run of another workflow is
  not overlaid, and the block says so. Nothing else in a view is
  a control beyond looking at a graph or a timeline.
- **A note is the author's.** It is drawn in the note style, with a lead-in naming who wrote
  it, in no status, accent or danger tone. A URL in it is text.
- **Reading and tab order are the spec's order.** No component reorders its children.
- **A refresh moves nothing.** It is a state update: it never moves focus, and the view is not
  a live region.

### A block's data

Each data-bound block says which state its binding is in, once and the same way
(`agent-ui/bound.tsx`):

| State | The block shows |
| --- | --- |
| loading | The shape of what is coming |
| no access | A sentence saying the person's access does not include this, from the daemon's `forbidden` |
| not found | A sentence; a run the person cannot see and one that does not exist read the same |
| not available | A sentence; this daemon does not answer the source, or the answer could not be read |
| could not load | The call failed and nothing earlier is held |
| last known | The earlier answer, dimmed, under a line that says so and gives its age |
| empty | The spec's own `empty` line |
| cut short | How many of how many are shown, under the block |

None of the first four is `empty`, which would say "there is nothing" where the truth is "you
cannot see it".

A view asks again when the daemon says something changed, and at most once a second a binding
(`use-view-data.ts`). Each answer names the notifications that make it stale. There is no
polling. Off live nothing is asked, and the rows held are marked last known.

## Comment

Comment is a way of looking. It changes no revision.

- **Every node is a target, in the view's own order.** Each node gets one bar above it: the
  word for its kind, its label (or its id in mono), and how many open comments sit on it. The
  bar is a button in the flow of the view, so `Tab` reaches the targets in reading order and a
  nested node's bar is inside its parent's box. Its name is "Comment on *kind* *label*". The
  view as a whole has a bar of its own, first.
- **Choosing a target chooses where the next comment goes**, and nothing else.
- **A marker is words**: "2 open comments", never a dot or a colour alone.
- **The comments are a list in the docked panel**, open ones first, where a new one is
  written. Only a person asking to see them opens the dock.
- **A comment written on one revision sits on the block with the same id in another**, and on
  the whole view when that revision has no such block. It says so. The daemon's anchor is
  never rewritten.
- **A revision may say it addresses a comment.** The comment then says which revision, and
  stays open until the person resolves it. Nothing reopens a comment, so no control offers to.
- **Reading and writing are offered separately.** Comment is offered where the daemon lists
  `ui.feedback.list`. The composer and Resolve are each present only for a method the daemon
  lists, and disabled with the reason while it is away.

The text is normalized to NFC, trimmed and checked with the protocol's own schema before it
is sent. When Resolve takes a comment out of the open list, focus moves to the next open
comment's Resolve, or to the list.

The frame around a node is the screen's, not the view's. `RenderView` takes one `frame`
component and tells it a node's id, the word for its kind and its label
(`agent-ui/outline.ts`), and nothing else of the spec.

## Compare

Compare draws the revision on screen beside another one, the earlier on the left, under a
list of what differs. One of Comment and Compare at a time: each takes the whole open view.

- **The list is the comparison.** Added, removed and changed nodes by id, each with the word
  for its kind and its label, and for a changed node the props that differ, named. A node
  under another parent, or in another place among its siblings, is "moved". Bindings that were
  added, removed or changed are listed too, because a block can read something else without a
  prop of its own changing. It is arithmetic over two specs the app has read
  (`compare-model.ts`), never a picture diff.
- **A difference is a word and a stroke style**, with no colour of its own.
- **Each side reads its own data**, as the person looking.
- **What cannot be compared says so.** A revision this app cannot read is not drawn and not
  diffed.

## Delete

Delete has no way back, so it confirms on the view's own row (RULES.md rule 17). The row
becomes the declared two-line variant: **Keep** first and focused, **✕ Confirm delete** in the
danger tone, and what it removes on the second line ("Deletes *title* and its 3 revisions from
this daemon. It cannot be brought back."). `Esc` goes through the layer stack. When the row
leaves, focus goes to the row that takes its place, or to the list when none is left.

## Writes, and a daemon that is away

Every write control is absent when the daemon does not list its method (a `--read-only`
daemon lists the reads only) and disabled with the reason while the daemon is away. A refusal
is said on the view it was about and announced, in the app's words for the daemon's
`details.reason`, never in text from a spec.

Across a transient loss of the same connection, the list and the open view are kept and
marked as last known. A read the daemon refuses for want of access is different: what was
held is let go, and the refusal is said.

## A view belongs to the connection it was shown under

What one daemon, or one grant on a daemon, may read is never drawn under another. This is
held twice, in the renderer and at the main process's dispatch boundary.

- **The binding.** One opaque key made of the connection target's epoch, the app's grant on
  that daemon and the daemon's identity (`src/ui-connection-binding.ts`). It is compared for
  equality and never parsed. Without a grant there is none, and nothing is read.
- **A read names the connection it is for.** Each read (`ui.views.list`, `ui.views.get`,
  `ui.feedback.list`, `ui.data.query`) carries the binding its screen expects. The main
  process refuses it before asking any daemon unless that is the connection of the moment, and
  refuses it again if the connection moved while the daemon was asked. The renderer also
  compares the answer's binding with the one it asked under.
- **A choice carries the binding it was shown under.** Use this revision, Keep, Pin, Unpin,
  Rename and Delete send the binding of the read the control, or its confirmation, was drawn
  from. A comment sends the binding its draft was begun under, and a resolve the binding of
  the read that showed the comment. The main process refuses one whose daemon or grant has
  changed, before any daemon client is touched.
- **The refusal is `CONNECTION_STALE`.** It is the app's own code, never sent by a daemon. The
  screen says: "the connection to the daemon changed since this was shown. Nothing was
  changed." Neither the daemon it was shown under nor the one in front now is written to.
- **Nothing is carried over.** When another daemon is focused, or this one grants the app
  anew, what the last connection read is hidden in the same render and read again. An answer
  that lands after the move is dropped. A question still open (rename, confirm delete) is
  withdrawn, and a comment draft is discarded.

The binding is stripped before the daemon sees the params: its strict schemas know nothing of
it.

## Not built

- **The coordinator does not propose views yet** (#1974). There is no preview beside the
  coordinator chat and no approval card. A draft reaches the list from an outside agent's
  credential or from `orrery ui save`.
- **Nothing in a view acts.** A row opens its object, and that is all.
- **No authoring in the app**, no sharing between people, and no view on a phone.
