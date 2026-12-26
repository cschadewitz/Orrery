# Setup, launch and maintenance

The surfaces in `10-information-architecture.md` are about work: what is waiting, what is
running, what is planned. This file covers the parts of the app that prepare that work or look
after the app itself. Most of them live on Settings (`⌘6`, called Config before 0.9.0) and arrived in 0.7.0. Each entry
below is short on purpose. It says what the screen is, where it lives in code, and which
design rules it leans on. The protocol, trust and recovery contracts behind each one are in
the docs it links, not here.

Every rule in `RULES.md` applies to these screens as it does everywhere else. Three of them
matter most here:
- **Rule 12, never invent data.** A disabled capability says it is disabled; it never
  pretends to collect, verify or activate.
- **Rule 17, confirm only what has no way back.** Review comes before any write.
- **A refusal never costs a draft** (`60-implementation.md`, Settings surface). Typed text
  survives navigation, refusal and lost acknowledgement.

## Guided launch

**Where:** `guided-launch/` (start at its `README.md`), opened by `orrery://launch`, the
**Launch work** button first in the Runs filter bar, or the palette (`palette-launch.tsx`). It
stands in the Runs list's place while open, and closing it returns to the surface it was opened
from (#1366).

Guided launch is how a person starts work from the app. It has two modes: **Submit a Request**
creates a Request and admits its workflow, and **Start a workflow** starts a run with no
Request. The flow is **Target and configuration**, then **Workflow** and its typed inputs,
then a **Launch preview**, then a **Permission review**, and only then the send. Each input is
an explicit value or omitted. An invalid typed value is held as typed and blocks the preview
with a reason.

It launches only on this computer's own daemon. Connected to another one, the page leads with that
and a button that opens the command palette on **Start or recover a run**, which works on any
daemon (#2425). While Preview or Launch is off, the reason is a sentence above the buttons, not
only their title, and an empty workflow list says why it is empty. A palette start that is refused
says so in the chrome's notice bar, because the palette has already closed (#2396).

The draft lives in `launch-context.tsx`, above surface navigation. Leaving Settings or pressing
`Esc` keeps the session, and an unsent or pending launch counts as an unsaved draft for the
update control. A launch whose acknowledgement was lost keeps its original intent: the screen
says "The launch intent is retained" and offers to restore that exact launch, never a new one
in its place. Only an accepted receipt navigates, and it goes to the run through the route
table.

## First-run project setup

**Where:** `first-run/first-run-section.tsx`, labelled **Dedicated project setup**. It is the
first section on Settings, open, until setup is done: on a fresh install, after a save nobody
bound for reopening, and during a recovery. Once the workspace it prepared verifies (or the app
is attached to a daemon somebody else started) and Settings reads a configuration, it moves after
the settings form, folded to its heading and a **Show project setup** button (#1356). It opens by
itself while a step, a recovery or the last action's outcome wants the person.

The settings form a first run lands on is its short view (#1362): about fifteen controls, the
agent's id, name, command, roles and default model and where work happens, each labelled in
words. Everything else is one click deeper under **Advanced**, in named groups, and Edit YAML is
there too. SSH hosts and Remote daemons are not drawn while only this computer is listed and no
remote daemon is set.

Machines have one vocabulary in copy (#1365): an **SSH host** is a computer Orrery reaches over SSH
to run agents and workspaces on (`hosts:`); a **connection profile** is how the app reaches a
daemon, saved on Machines; a **remote daemon** is another Orrery daemon that delegating agents send
steps to (`remotes:`).

First-run setup prepares a workspace before there is a daemon to talk to. It covers:
- choosing directories, then **reviewing** them before any file is created
- creating a reviewed private workspace and sample files
- connecting the selected workspace
- binding the saved configuration for reopening, after a review of it and of the local
  executable checks

When the last session did not close cleanly, the section says so and offers same-boot recovery.
Marking the previous session ended is an act with no way back, so it is confirmed on its own
row with the consequence beside it (rule 17). The screen never adopts or stops a process it
does not own, and it says when writer ownership is unknown. Every refusal tells the person what
was preserved ("Existing files were preserved").

The section is laid out in steps, each with its own heading: the selected directories in one
sunken list (names in sans, paths in mono, never cut), the step's next act as the primary
button, and **Reopening and recovery** grouped below. A refusal sits in its own block on a
`status-failed` rail, never the danger tone: "Setup was refused", then the reason main gave,
then what to do. Main writes those reasons for the screen (`first-run/refusal.ts`); a raw
operating system or Git failure is named by its code and never shown as text.

## Local diagnostics

**Where:** `diagnostics/diagnostics-section.tsx`, drawn on Settings only in a build that can
collect diagnostics (`DIAGNOSTICS_PRODUCTION_ENABLED`). While capture is unavailable Settings
shows no diagnostics section at all (#1356); nothing else about diagnostics changes.

Local diagnostics is an on/off setting, a lookback (one to fifteen minutes, five by default)
and an explicit local export, with **Choose destination** and Save as separate steps. As of
0.7.0, **production capture is disabled**. The section says that the setting records a choice
and that this build does not collect production diagnostics. It also says when an earlier
export's outcome is unknown, and it never claims to have a complete export history. Report
contents stay in the main process until they are saved. There is no in-app viewer.

## Prompt templates

**Where:** `template-authoring/` (start at its `README.md`), the **Prompts** tab of the Workflows
surface (`orrery://prompts`, `template-authoring/prompts-surface.tsx`, #1380), and the **Prompt
templates** palette command. The tab's list groups the catalog as prompt templates, partials (an
id other templates include by exact id) and pack variants (`pack/id`, which replaces `id` for a
run that names the pack), each with what uses it; the editor beside it shows the one selected.

**A new prompt template (#1379).** **New prompt template** above the list, the empty catalog's action, the
`orrery://prompts?new` route and the **New prompt template** palette command open one sheet
(`template-authoring/new-template-sheet.tsx`): a name, the id derived from it (a slash puts it
in a folder), and a blank skeleton or a copy of a catalog template to start from. It says where
the file will be saved, `<folder>/<id>.md`, and when no configured `templates` pattern covers
that folder it offers to add one (checked by default), which it saves and applies before asking
the daemon. The folder itself must already exist (the daemon makes none), and a nested id's
folder too; otherwise the daemon's refusal names it. Create writes nothing: `templates.create` derives the source, which opens as the
session's one draft, listed with the prompt templates as "draft", and the editor's reviewed
Save creates the file without overwriting one. The daemon's refusal (the id or a file already
there) is shown as it says it, and the sheet stays open. Offered only where the daemon serves
`templates.create` (protocol 2.33), and only while no other source is unsaved.

The app calls them **prompt templates** everywhere (#1381): never "instruction template",
"template source" or "templates and packs". The editor is for authoring prompt templates. It
has a catalog of prompt template ids, each one's declared run context, its versions and known uses, and editable Markdown with front
matter. It also has a preview form, validation errors from the daemon, and a change review. The
preview form (`template-authoring/preview-form.ts`) asks for what the previewed prompt template
and the partials it includes read: a body for each artifact it requires or names, a value for each
context path, and a list, one item per line, for each path a `{{#each}}` walks. Nothing real is
read. When the daemon cannot render the preview, it says why (an unknown function, a bound it
hit), and the editor shows that reason. That preview is the prompt template alone. The prompt a
step sends, with the instruction paragraph and deliverables block the engine appends, is in the
workflow editor's inspector under **Prompt this step sends**
(`workflow/editor/step-prompt-preview.tsx`): it is the dry run's own prompt for that step, read
from a dry run of the draft's current revision, so it is the text the dry run records. **Edit prompt
template** there opens the step's template on the Prompts tab from that step
(`orrery://prompts/<id>?workflow=<id>&step=<node>`), and **Insert variable** then also offers that
step's own context (`template-authoring/step-variables.ts`), read from the caller's draft of the
workflow, or the published workflow when there is no draft: its inputs by alias
(`inputs.<as>.content`), the variables its run reads (`vars.*`, never a secret launch input), the
outputs it is asked for (`deliverables`), and the artifacts other steps produce. **Insert variable** (`template-authoring/variables.ts`) puts what a template
can read at the cursor: the artifacts it declares in `requires:` first, then the documented context
(`docs/DATA-MODEL.md`, "Expression / template context"), then the catalog's partials by exact id. The mounted flow (`template-authoring/surface.tsx`) changes a template in one
review and one confirmation (#1380):
1. **Validate and review** has the daemon check the draft and list its changes. It writes nothing.
2. **Save and apply** saves that exact reviewed source, then validates the saved catalog for Apply
   and activates it for future launches, in the same press. Other edits are kept until their
   source is saved or explicitly discarded. Admitted runs keep the instructions they captured.

The automatic Apply is bound to the save's receipt: it validates and applies only the catalog that
save acknowledged (same target, catalog revision, configuration revision and generation), and
sends nothing if a refresh replaced it in between. When the save lands but Apply does not, the
message says so with the reason, and **Apply all saved templates** applies the saved catalog once
reviewed. That button activates the whole saved template catalog, every template and partial,
not only the one selected, so it also applies templates saved earlier or elsewhere.

The isolated editor's **Publish reviewed template revision** label is not used on the mounted
surface. A change to the source, the target or write authority invalidates the review and any
pending preview, and a response that arrives late never lands on a newer draft. A step's
template is chosen in the workflow editor's inspector (#1374), inside the draft; the separate
assignment form that wrote the workflow file around the draft system is gone (#1380).

## Updates

**Where:** `chrome/update-control.tsx` and `chrome/mac-update-control.tsx`, in the title bar.

The update control is described in `10-information-architecture.md` (the window): one button
whose label is the updater's state, and which the palette also lists. The design rules are:
- A restart never discards a draft.
- The window is `inert` while a restart is being prepared.
- An error is announced once, not shown as a stack of alerts.

On macOS, when the general updater is unavailable, the title bar shows `MacUpdateControl`
instead. It offers **Approve** and **Defer** on one exact candidate, and it hides itself when
main owns no candidate. As of 0.7.0, the macOS updater's approval, download and replacement
paths are built but not available in production, so a production build shows no Mac control at
all.
