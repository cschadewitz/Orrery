# Information architecture

## The window

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/diagrams/app-window-dark.svg">
  <img alt="The app window: a title bar across the top, a 228px sidebar, the primary pane under its object header, a 420px docked panel for artifacts, and a status bar across the bottom." src="../assets/diagrams/app-window-light.svg">
</picture>

A custom title bar with `-webkit-app-region: drag`, no OS chrome relied upon, inset for the
macOS traffic lights and for the Windows caption buttons by platform-detected padding only —
nothing else about the layout changes per platform. The window is frameless so that this is
the only title bar: the OS title bar is hidden, macOS's traffic lights sit centred in their
inset, and Windows draws its caption buttons as a Window Controls Overlay themed from the
tokens. Linux keeps its window manager's frame (`src/main/window-chrome.ts`).

The title bar holds the brand, the waiting count, the update control and **Commands** with its
`⌘K` key cap, in that order (`chrome/title-bar.tsx`). The connection indicator is the status
bar's, with **Connect to a daemon…** beside it when the app owns its connection, a read-only
reason when writes are refused, and the daemon's version at the end (`chrome/status-bar.tsx`).
The update control is one button whose label is the updater's state ("Check for updates",
"Download 0.7.1", "Downloading 40%", "Restart to update to 0.7.1"). It is also registered as a
global command, so the palette lists it. While a restart is being prepared the window is
`inert`, and the restart refuses to go ahead while any draft is unsaved (`update-drafts.ts`).

Nothing sits between the title bar and the sidebar. The connection bars
(`40-connection-states.md`) and a link's landing notice are the primary pane's: under the
object header, or at the top of the pane on a surface with no header. A notice is a claim
about the pane it sits on, and one stretched across the rail reads as an alert about the
whole window. The landing notice appears only when a link could not be honoured: a URL this
version does not understand, a link that arrived with no daemon answering, an object the
surface does not have, or a counterpart the app cannot follow yet. A link that worked says
nothing, because the object header already names what is open. Dismissing a notice hides
the sentence and leaves the place it landed.

The two widths in that diagram are defaults, not fixtures. Every boundary in the window is
draggable and the size is remembered per boundary (#276) — the sidebar and the docked panel here,
and inside the surfaces the Runs step detail, the run tree over the event timeline, and the Plan
request rail. Each has a floor and a ceiling so neither pane can be dragged to something
unusable, and each gives way to the collapse and overlay rules below their breakpoints;
`50-accessibility-and-keyboard.md` has the keys, `60-implementation.md` has where the size lives.
The splitter is the shell's, so a surface still to be built inherits a resizable edge rather than
inventing one — the dependency graph, the risk matrix and the decision log all want a pane
boundary and none of them has to draw its own.

## Seven surfaces, and Views, Evals and Memory where a daemon offers them

| Surface | Glyph | What it answers | Phase |
| --- | :---: | --- | --- |
| **Attention** | ◆ | What needs me right now | 1 — shipped |
| **Runs** | ☰ | What is happening and what happened | 1 — shipped |
| **Plan** | ⬡ | What is coming, why it is not moving, what it depends on | 2 — shipped in v0.5.0 (#170); the graph, risk and decision modes shipped in v0.6.0 (#171–#173) |
| **Workflows** | ⑂ | What the workflows are, and changing them | Added with the editor (#181): the list, the viewer (#177) and the editor (#180–#182) |
| **Agents** | ◉ | Who is doing the work and are they healthy | 1 read, 2 write — both shipped |
| **Settings** | ❋ | How the system is wired | 2 — shipped in v0.5.0 as Config (#175, #266); the configuration studio, templates and first-run setup in 0.7.0; named Settings in 0.9.0 (#1366) |
| **Machines** | ❐ | What every daemon I run is doing, side by side | Added in 0.8.0 (#882): watched machines, read-only, one focused for writes |
| **Views** | ◰ | What I asked an agent to lay out for me, and kept | Incubating (#1971, ADR 0016): in the rail only when the daemon lists `ui.views.list` |
| **Evals** | ◭ | Which version of a workflow or prompt does better, and how sure that is | Incubating (#2475, ADR 0017): in the rail only when the daemon lists `evals.suites.list` |
| **Memory** | ❡ | What this project remembers, and is it right | Experimental (#1407, ADR 0012): in the rail only when the daemon lists `memory.list` |

**Workflows is the sixth surface, added with the editor.** The design had five, with the
workflow viewer living under Config, reached only by link, from the palette, or from a run's
"the workflow it executes". That left a workflow nothing had run yet with no way to it from the
rail. With no workflow named, the surface lists every registered workflow, with its version,
size and whether a draft is open; **Open** is the viewer and **Edit** the editor. It sits after
Plan, with the surfaces about work, so Agents and Config (now Settings) moved to `⌘5` and `⌘6`.

**Machines is the seventh, added for several daemons (#882).** Every other surface shows one
daemon, the **focused** one, and every write in the app goes to it. Machines lists the focused
daemon beside every machine the person chose to watch (saved SSH profiles) and the bundled
daemon the app parked when focus moved elsewhere, each as a section with its connection state,
its waiting gates and permission asks, its active runs and, when the daemon reports them, its
agent session slots and queue depth (#873). Unfocused machines are read-only: their rows name
the work and do not open it, and **Focus** goes through the same probe and draft check as the
connection dialog. A machine that drops out keeps what it last said under "Last heard …", and
one that has never answered says "Not read yet", so a missing machine never reads as idle.
Notifications from a machine say which one ("Build is waiting on build-box"), and clicking one
from an unfocused machine opens Machines rather than a route on the focused daemon. It is last
in the rail, `⌘7`, so no existing shortcut moved.

**Views is the eighth, and only where the daemon offers it (#1971, ADR 0016).** A view is a
layout an agent designed for one person out of a fixed catalog of components and read-only
data sources; the daemon keeps it for that person and fills it in as that person. The surface
is the list of their views (Pinned, Drafts, then the rest) beside the one that is open. A
view's header says who designed the revision on screen and when its data was read, and holds
the acts: **Revisions** (look at any held revision, and **Use this revision** to make it the
one they see), **Keep** on a draft, **Pin** or **Unpin**, and **Rename** and **Delete** under
More. Nothing an agent saves changes what the person sees: a revision an agent proposed waits,
labelled as an agent's, until the person uses it, and a draft nobody keeps is removed by the
daemon on the date the surface prints. Delete is confirmed on the row it is about.

Two more controls are ways of looking, and neither changes which revision the person sees
(#1972). **Comment** turns every block of the open view into a target, in reading order and
reachable by `Tab`, named by its component and its label; the comments are a list in the
docked panel, where a new one is written, and a block with open comments says how many. A
comment written on one revision sits on the block with the same id in another, and on the
whole view when that revision has no such block. A revision may say it addresses a comment:
the comment then says which revision, and stays open until the person resolves it. Nothing
reopens a comment. **Compare** draws the revision on screen beside another one, the earlier on
the left, under a list of the blocks added, removed and changed, by id, with the changed
props named. Comment is offered only where the daemon lists `ui.feedback.list`, and writing
and resolving each only where it lists that method.

The surface is in the rail, at `⌘8`, in the palette and in the route table only while the
focused daemon lists `ui.views.list` in `hello.methods`. A daemon with the `agent-ui` flag off
lists no `ui.*` method, and the app then has the seven surfaces above and nothing that hints
at an eighth. It is last in the rail, so no existing shortcut moves when it appears. A link to
a view opened against a daemon that does not offer views says so and opens nothing.

**Evals is the ninth, and only where the daemon offers it (#2475, ADR 0017).** An eval suite is a
file that names a workflow or a prompt, its cases and the versions to compare; an experiment runs
every case with each version, several times. The surface has two places. The first is the suites
beside their experiments, newest first, with a suite that cannot run still listed under what is
wrong in its file. The second is one experiment, read from the top: **the answer in words**, which
is the report's own sentence and the one the command line prints; then the versions side by side;
then a grid of cases by version. Opening a cell puts its trials in the docked panel, each with its
grades, why each was given and the way to its run, and **Compare** puts two trials of one case side
by side in the page's place.

A trial that ended with neither a pass nor a fail is counted beside the passes in its own words
(ungraded, needed a person, did not run, not finished) and never as either. A cell wears a
verdict's mark only when all of its trials share that verdict. The surface shows no time remaining,
because nobody knows one, and a cost that agents did not report says so.

**A suite is made and changed here too (#2476)**, in the surface's place: **New suite…** beside the
list, **Edit** on a suite, and **Make an eval case…** on a finished run, which asks for the suite it
goes in. The editor is a form over the file: each field names its key, a problem stands beside the
field it is about, and the number of trials, with whether they could tell the versions apart, is at
the top while the person types. A suite may be saved before it can run. When somebody else changed
the file, nothing is written, the draft stays, and Reload puts the person's changes on the new file.

Starting is asked about in place, with everything it may spend or send on screen first: the number
of trials and why it is that many, what each version runs, each limit with what it does not stop,
and the agents that judge with what they are sent. If the suite changed after that was shown,
nothing starts and the new plan is shown. If the answer to a start is lost, the page never says that
nothing started: it names the experiment, looks for it, and offers only the same start again, which
cannot make a second one, also after the person has left and come back. That is remembered only while
the window is open: after the app restarts, the list of experiments is where to look. Cancel is
confirmed in the page, the safe answer first.
Suites are files and nothing here edits one.

It is at `⌘9`, after Views in the rail, in the palette and in the route table only while the focused daemon
lists `evals.suites.list`, by the same rule as Views. The two are independent: a daemon may offer
either without the other, and each keeps its own digit. Choosing Evals in the rail goes to the
suites, not to the experiment a link last opened.

**Memory is the tenth, on the same terms (#1407, ADR 0012).** It lists the notes project memory
holds that this person may see, beside the one that is open, and is where a person writes,
edits, pins and forgets one. Its other half is the digest Attention shows, over a period chosen
there. It is in the rail, last, in the palette and in the route table only while the focused daemon
lists `memory.list`, which it does with the `project-memory` flag on. It has no digit of its own:
there are nine, and `⌘0` resets the zoom. The spec is [110-memory.md](110-memory.md).

Phase 2 is the configuration and monitoring wave, and as of v0.5.0 every surface the design
then had — the five before Workflows — has content. Plan is the schedule table, the scheduler's explanations, a requests sidebar and the
journal, and as of v0.6.0 its object header's mode control has five positions — Schedule,
Risks, Decisions, Dependencies, Journal — with the risk matrix (#172), the decision matrix
(#173) and the dependency graph (#171) behind them. **The docked panel is a Plan surface as
well as a Runs surface**: Plan owns what is in it and names it — "Work item" for the schedule
row's inspector, "Risk" for a selected risk's status, held items and journal entries, and
"Relationships" for the graph's inspector (blocked by, blocks, waive). Settings (called Config
until 0.9.0, #1366; its id, `⌘6` and `orrery://config` links are unchanged) is `orrery.config.yaml` as a reviewed form over the schema the daemon describes, beside
the raw file, with the permission sidecar as its second document. As of 0.7.0 it is the
configuration studio: Save is reviewed and Apply is separate. As of 0.9.0 the form is short
(#1362): each key has a label in words, a group and a tier in `config/structured-form/presentation.ts`.
Default keys (per agent its id, name, command, arguments, roles and default model; for the
workspace where work happens, the folder or repository and the base branch) are drawn first.
Advanced keys sit under **Advanced** in named groups that are collapsed disclosures, and hidden
keys stay in the file, named where the file sets them. **Edit YAML**, the raw file, is under
Advanced; the header's **Form** comes back from it. Each concept has one editing place (#1365):
an agent's permissions — its configured rules, its fallthrough and the grants "allow always"
wrote — are edited on Agents › Permissions, and the Settings form and its Permissions section link
there; an edit to a configured rule joins the settings draft and is saved through Settings'
review. The first-run setup and local diagnostics sections sit at its
top (`60-implementation.md`, `90-setup-launch-and-maintenance.md`).

**Launch work is not a setting (#1366).** It used to be a button in Config's header and closed
back to Config. Its entry is now the first control of the Runs filter bar and the palette's
"Launch or recover work", both on `orrery://launch`; while open it stands in the Runs list's
place (the rail marks Runs), and closing it returns to the surface it was opened from. The
rail's Runs leaves it for the list; its draft is kept by the launch provider either way. The workflow viewer
(#177), where `orrery://workflow/…` lands, moved to the Workflows surface with the editor. The
Workflows surface has two tabs, **Workflows** and **Prompts** (#1380): prompt templates live
beside the workflows whose steps use them, no longer behind a Config header button.

The glyph column is `semantics.json`'s `surface` map, bundled in the symbol face like every
other glyph the app draws — it is never the OS's. It sits beside the label in the sidebar and
becomes the whole of it below 960px, where the rail collapses (`50-accessibility-and-keyboard.md`),
so the six are chosen to be told apart in greyscale at `--icon-md`: a solid diamond, three
bars, a hollow hexagon, a fork, a ring round a dot, a radial burst. Attention carries the same ◆ the
waiting status does, deliberately — the surface for what is waiting on a person is the one
place that shape means the same thing twice. Settings is radial rather than a cog because no
OFL face Orrery bundles draws one (U+2699 is in neither Noto subset), and an OS cog would be a
different drawing on each platform.

Attention is a surface, not a notification tray: it is first in the sidebar, it has a
permanent keyboard address (`⌘1`), and it is the app's landing screen. When nothing is waiting
it says so and the runs that failed are still listed below; when nothing has failed either, it
lists the runs that are in flight, and `Enter` opens the selected one. So the top item in the
sidebar is never a dead end: it answers "what needs me" first and "what is happening" when the
answer to the first is nothing. Only a workspace with nothing waiting, nothing failed and
nothing running is an empty screen, and then the screen is honest.

## Dual spine

Runs and Plan are peers, not parent and child. A run is an *execution*; a work item is a
*commitment*. They have different lifetimes — a work item outlives the runs that attempt it,
and a program run spans many work items — so neither can be the other's container.

They are joined by the **object header**, which is present on every screen that has an object
and is the only breadcrumb in the app:

```
❝ 5BNH42  ▸  Database schema ⬡ 5M579G  ▸  Database schema ☰ JH7X8P  ▸  design (attempt 2) ◫ C6SE2Q
 request          work item                     run                         step
```

Every crumb is a link, every crumb has a type label, and the crumb for the object you are
looking at is not a link. A crumb leads with the object's name and follows its type label
with the id's token — the kind's glyph and the last six characters, faint (`ObjectId`) — so
two runs of one name are told apart in the trail; an object with no name on any read model,
which today is a request, is its token in the name's place. From any crumb, a menu offers
**Copy link**, **Copy id** (the whole id, not the six characters on screen) and the
counterpart objects: from a work item, "runs that attempted this" and "dependencies"; from a
run, "the work item it claims" and "the workflow it executes". This is how cross-linking
works — one component, no dead ends, and no surface needs to embed another's navigation.

A trail that does not fit **folds its middle into `…`**:

```
❝ 5BNH42  ▸  …  ▸  Database schema ☰ JH7X8P  ▸  design (attempt 2) ◫ C6SE2Q
❝ 5BNH42  ▸  …  ▸  design (attempt 2) ◫ C6SE2Q
```

Things give way in one order. First the middle folds, nearest the root first, until what is
left is the root, `…`, the parent and the current crumb; then the parent folds; and only then
is the current crumb's name cut at its end. The root and the current crumb never fold, and a
trail of one or two crumbs never does. Folding comes before cutting because a folded crumb is
whole one click away, while a cut name is on screen and unreadable, and two runs called
"Database schema" and "Database migration" differ at exactly the end that is cut. The current
crumb's name is the one that is cut because the surface under the header names that object
whole — its selected row, its detail pane — and the root may be named nowhere else. The type
label, the id token and the version are never cut. Whether the trail fits is measured, never
counted: a wide window shows the whole chain, and the mode control and the actions keep their
width. `…` is a button in the tab order that opens a menu of the folded crumbs — type, name
and token — and choosing one goes where the crumb would have. Its accessible name lists what
it holds ("2 hidden levels: work item Database schema, run Database schema"), so the trail a
screen reader walks still names every level, in order. A folded crumb's own menu is reached by
opening it; `…` lists objects, not their menus. Crumbs and `…` are set in `label`, like
every control, and the header is one line (`bar-object`) whatever folds.

## Deep links

`orrery://` URLs open the app and resolve to exactly one object, so another tool (Kepler, Zed,
a CI comment) can hand a person a place rather than a search.

```
orrery://run/7f3a2c                      the run tree, that run selected
orrery://run/7f3a2c/step/build.2         step detail, attempt 2, output scrolled to its start
orrery://gate/91c4                       attention surface, that gate focused, answer buttons armed
orrery://item/auth-sso-epic              plan, that work item, explanation panel open
orrery://plan?mode=deps&focus=auth-sso   plan in the dependency graph, that node selected (#171)
orrery://artifact/spec.md@v3?run=7f3a2c  the docked panel, that artifact, version 3
orrery://file/workspace/7f3a2c/src%2Fa.ts?line=41
                                         the docked panel beside any surface, that file of the run, at line 41
                                         (#2541; incubating)
orrery://file/artifact/art_01M4MA2C…     the same panel, an artifact by its id (#2541; incubating)
orrery://file/media/7f3a2c/med_01M4M9…   the same panel, a picture or recording a tool returned (#2541; incubating)
orrery://launch                          Launch work on Runs, including setup/recovery (#1366)
orrery://config                          Settings, the configuration document focused
orrery://config/permissions              Settings, the permission sidecar focused
orrery://config/settings                 Settings, the settings form rather than the YAML (#1365)
orrery://config/agents/claude-local      Settings form, that agent's entry, its command focused (#1369)
orrery://workflow/ai-sdlc                workflow viewer, no run overlaid
orrery://workflow/ai-sdlc?run=7f3a2c     workflow viewer with that run overlaid
orrery://workflow/ai-sdlc?node=build     workflow viewer with that node selected (#2253)
orrery://workflow/ai-sdlc?edit           workflow editor on that workflow's draft (#181)
orrery://prompts                         the Prompts tab of Workflows (#1380)
orrery://prompts/sdlc/review             the Prompts tab, that prompt template selected
orrery://prompts?new                     the Prompts tab with the New prompt template sheet open (#1379)
orrery://agent/claude-local              agents, that agent's card scrolled to, focused and selected
orrery://agent/claude-local/permissions  agents, that agent's permissions open (#1365)
orrery://coordinator/thr_01M4MA2C…       the docked panel beside any surface, that coordinator thread (#1883; incubating)
orrery://view/view_01M4M9…               Views, that view, on the revision its owner sees (#1971)
orrery://view/view_01M4M9…?rev=3         Views, that view, looking at revision 3 without using it
orrery://evals                           Evals, every experiment (#2475)
orrery://evals/refund-answers            Evals, that suite and its experiments
orrery://eval/exp_01M4M9…                Evals, that experiment
orrery://evals?new                       Evals, a new suite in the editor (#2476)
orrery://evals?edit=refund-answers.yaml  Evals, that file of evals/ in the editor
orrery://evals?run=run_01M4M9…           Evals, that run on its way to becoming a case
orrery://memory                          Memory, the notes (#1407)
orrery://memory/mem_01M4M9…              Memory, that note open
```

Three of those lines are corrections made when the table was implemented (#165), and each
one is worth keeping in mind before a new form is added:

- **An artifact carries the run that produced it.** Versions are monotonic per (run, name),
  so `orrery://artifact/spec.md@v3` alone names as many artifacts as there are runs with a
  `spec.md`. The `?run=` form is canonical and is what **Copy link** emits; a bare name is a
  palette *search*, not a link.
- **`orrery://item/…` named a surface that did not exist yet** — Plan (#170) shipped in
  v0.5.0, and the link now lands on the schedule with that work item selected and its
  explanation open, exactly as the table above promises. An id this plan does not have
  leaves the table as it is and says which id it was holding, because a link is never
  dropped and never answered with something that was not asked for. **`orrery://plan?mode=…`
  names the surface's own object** (#171): the plan is what the header is about, so the host
  is `plan` and the query says how it is shown (`mode`) and what is selected (`focus`); a
  work item's "dependencies" counterpart, which resolved to nothing in v0.5.0, is now this
  link with `mode=deps` and the item focused.
  **`orrery://workflow/…` is built as of #177** and lands on the viewer, now on the Workflows
  surface (#181), with `?run=` overlaying that run's path over the graph and `?edit` opening
  the editor on the workflow's draft. With no workflow named, the surface is the list of
  workflows; Settings (`⌘6`) is the configuration form and the raw file (Edit YAML), and `orrery://config` or
  `orrery://config/permissions` focuses one of its two documents.
- **`orrery://agent/…` was missing.** The Agents surface shipped in v0.4.0 and the palette lists
  agents, and every palette entry has to hand back a canonical URL. Since #1369 it lands on the
  card (scrolled to, focused and selected), and `orrery://config/agents/<id>` is the one link into
  a field of the form: an agent id is the key workflows and roles name it by, so it is stable,
  and it is where a card's "Check its command" goes when the command is not found.

- **`orrery://file/…` says which file is meant and nothing else** (#2541). It carries no credential,
  host or address. It may end with `connection=<id>`, the app's own id for a saved connection. On any
  other connection the app says so, and it never connects by itself. The path has to pass what a path in an
  agent's output passes, the connection has to be allowed to read a run's workspace, and then the
  daemon decides, as for a click. **Copy link** in a file's menu makes one.

A deep link to an object the daemon cannot currently produce lands on the object's screen in
its disconnected state with the id shown, never on a blank window or a generic error. A URL
this version of the app does not understand says so, with the URL, rather than being
swallowed — a newer build may know what it means.

**One table resolves all of them.** A URL arriving on a cold start, through macOS's
`open-url`, through a second launch's command line, from **Copy link** in an object header,
or from the palette's jump row is the same object selected the same way
(`renderer/src/route-table.ts`). A second launch focuses the window that is already open
rather than opening a second one onto the same store.

## Command palette

`⌘K` / `Ctrl+K`. Three kinds of entry, in this order: **actions** on the current object
(answer a gate with each option it offers, cancel or resume a run, start a run, waive a
dependency, decide or reopen a decision, update a risk, release a claim, toggle density —
every write the daemon serves, as of #178), **navigation**
(recent runs, work items, agents, config files, workflows), and **search** (step and artifact
names, and through the daemon, event text and artifact contents). Typing a bare run id — `run_` and a ULID, or `run_` and a UUID, which is what a
run started from a request or the app is given — or an `orrery://` URL jumps straight to it. A
row that acts on an object names it and follows the name with its id token
(`labelMachine`), and matches the whole id it never draws, so pasting an id or typing the
six characters a row showed finds the row. The
palette is the only place a phase-2 write action needs to be discoverable, which keeps the
chrome of phase-1 screens empty.

The highlighted row is the palette's one selection, and it belongs to the keys. Hover tints a
row and moves nothing, so a stray mouse cannot change what `Enter` does; a click is a choice,
and takes the selection with it.

Every object row is an `orrery://` URL and opens through the route table above, which is what
keeps one resolver rather than three (#206). Two limits are worth writing down rather than
approximating: navigation lists the **ten most recent runs** and the configured agents, since
a person looking for the two-hundredth run types its id and the jump row takes it; and event
text and artifact *contents* are searched by the daemon, never by the renderer (#255). The
palette waits a moment after the last keystroke, then asks the daemon's `search` method,
which reads the runs the caller may see, newest first, within a hit limit and a deadline, and
answers with places: a run and the step an event belongs to, or a run, an artifact name and a
version. Each hit is still an `orrery://` URL. Only text artifacts are read, secrets are
redacted before matching, and identifiers are not searched (the jump row takes those). A scan
cut short by the limit or the deadline ends in a disabled **More matches may exist** row
rather than implying it found everything. A daemon that does not list `search` in
`hello.methods`, such as a 0.7 daemon, gets step and artifact names only. There is no index
yet, so a search is a bounded scan rather than a lookup.

With the incubating flag `remote-files` on, navigation also has the last 20 files opened in this window
(#2541), the latest first. The list is held in memory only, and goes with the window or with a change
of connection.

## What the app deliberately does not have

- **No dashboard.** The app ships no dashboard and no screen of aggregate charts. Every number
  in the status bar is a count you can click into. A person may keep views they asked an agent
  for (Views, #1971, where the daemon offers them): each is made only of catalog components,
  every row links to its object, every count is a bound read the daemon answered as that
  person, and a view never stands in for Attention. The daemon's web page (the
  [daemon dashboard](../daemon-dashboard.md), experimental) is a separate, read-only surface in a
  browser, served by the daemon itself; it is not part of the app.
- **No global search screen.** Search lives in the palette and in per-surface filter fields.
- **No settings screen separate from Settings.** Application preferences (theme, one density for
  every surface, automatic updates, which notification tiers notify, and one Reset layout for
  dragged panes, #1359) are the **App** section of the Settings surface, stored separately from the Orrery
  YAML and labelled as such in one line (#1366), so there is one place to look. They save immediately and have no draft:
  they are the person's own window, not the workspace's configuration, and a Save button
  would imply a choice had not taken effect while it plainly had.

  **Settings shows two documents, and the second is not YAML (#266).** The ADR 0009 permission
  sidecar — `orrery.permissions.json`, where an answer of "allow always" is written — is the
  other document `config.get` returns, and Settings renders it beside the YAML: each agent's
  effective policy in evaluation order, every rule chipped `config` or `sidecar`, and the
  sidecar's own JSON in a second raw view. So the surface holds three things stored in three
  places, and each one says where it lives.
