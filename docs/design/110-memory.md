# Memory

The Memory surface: the notes project memory holds, one note in full, and a person's changes to
them. It exists behind the daemon's experimental `project-memory` flag (#1387,
[ADR 0012](../adr/0012-project-memory.md)). What a note is, who may see one and how one is learned
are in [PROJECT-MEMORY.md](../PROJECT-MEMORY.md); this page is the surface.

The rule underneath it: **the surface shows what the note records, and says what it does not
know.** Every fact on it is a field the daemon returned. Nothing is guessed about why a note was
learned, and no change is called done before the daemon answers.

Code: `packages/app/renderer/src/memory/`. `60-implementation.md` ("The Memory surface") has the
implementation notes.

## Where it is

Memory is the tenth surface, glyph `❡`, last in the rail. It has no digit of its own, because there
are nine; it is in the palette (`⌘K`). It exists only while the
focused daemon lists `memory.list` in `hello.methods`. With the flag off nothing in the app hints
at it. The list of methods survives a disconnect, so the surface stays while its daemon is away.

| Way in | Opens |
| --- | --- |
| The rail, or the palette | Notes, with the first one open |
| `orrery://memory` | The same |
| `orrery://memory/<id>` | That note |

A link to a note against a daemon without memory says so and opens nothing. A link to a note that
is not there, or is not this person's to see, says no note matches and prints the id whole.

Nothing here is counted in the rail or the title bar, and no note raises an OS notification: a
note blocks no run. Waiting notes are still in Attention, below the waits.

## Notes

A split. The list is on one side and the open note on the other, across a pane splitter; each
scrolls for itself. In a narrow or zoomed window the note goes under the list.

A row is the declared two-line variant. The first line is the note's own words and its id token,
because a note has no name. The second is its state, its kind, whose it is and where it applies.
The order is waiting, pinned, active, stale, superseded, and newest first within each. One filter
takes text (the note, why, topic, kind or id) and one takes the state.

A note's state is memory's own word and never a run status, so it is drawn as a plain chip.

| State | Is | Can be |
| --- | --- | --- |
| waiting | A proposal | Accepted, accepted in the person's words, or rejected, on Attention's card |
| pinned | Active, at L3 | Edited, unpinned, forgotten |
| active | Active, below L3 | Edited, pinned, forgotten |
| stale | Faded | Edited, forgotten |
| superseded | Replaced by another note | Forgotten |

Under its words, the open note lists its level and what that means, trust, owner, place,
visibility, topic, who wrote it, its times, the notes it replaced, was replaced by or is a copy
of, and its sources with their quotes. A run opens in Runs and another note opens here.

## Changing a note

- **Remember something** and **Edit** are one form above the open note. Edit writes a new note in
  the old one's place and says so, with what does not carry over: a pinned note's replacement is
  not pinned. Whose a note is and where it applies cannot be edited.
- **The form stays while the person looks around**, so an existing note can be read while a new
  one is written. It counts as unsaved work for an app update.
- **Pin and Unpin do not ask.** Each takes back the other.
- **Forget asks** (RULES.md rule 17): Keep first and focused, `✕ Confirm forget` in the danger
  tone, `Esc` keeps. Afterwards the surface shows the daemon's own sentences on where copies may
  remain.
- **A failure is not called "nothing changed".** The app says the daemon did not confirm it, and
  reads the notes again.
- A control is absent when the daemon does not list its method, and disabled with the reason
  while the daemon is away.

Every control is reached with `Tab`, and the list with `J`/`K` or the arrows. When the control
holding focus leaves with its note, focus goes to the list; the form gives it back on Cancel.

## Digest

The section Attention shows, over the last 7, 30 or 90 days, with undo on what was made active on
its own. Above it, one line says whether Orrery is learning here, from the saved configuration.
**Pause learning in Settings** puts `memory.learningPaused` in the Settings draft and opens
Settings, where every configuration change is reviewed and saved. An unsaved change says so.

## Settings

The `memory.*` keys are one advanced group, **Project memory**, closed until opened. Its help says
they are used only while the feature is on, since the form does not know the flag.

## The moves a note has made

The open note's **Moves**, oldest first, from `memory.history` (protocol 2.190): written or proposed,
left for a person by a gate, accepted, confirmed, marked stale, pinned or unpinned, moved between
levels, replaced. Each says when, by whom, any other note it names, and the reason if one was given.
At most the newest 200 are shown, with a count of the rest. It is read again whenever the notes are,
and is absent on a daemon that does not list the read. A kind this app does not know is shown by its
name.

A later read that got no answer keeps the moves, with the time they are from and why. One the daemon
refused takes them away: the note may be forgotten, or no longer this person's to see.

## The connection it was shown under

What one daemon, or one grant on it, returned is never drawn under another. When either moves, the
list, an outcome and a half-written note are let go in the same render, a change is not sent, and
a late answer is dropped. A disconnect alone keeps the list, with the time it is from.

The window hears of a move a moment after the main process has made it, so hiding is not enough to
keep a note's words where they were written for. Every `memory.*` call, Attention's answers
included, therefore names the connection its screen is drawn for: the target, the grant and the
daemon's identity, the binding Views use (`src/main/memory-binding.ts`,
[100-agent-designed-views.md](100-agent-designed-views.md)). The main process compares it once the
workspace is ready and before it takes a client, and refuses a mismatch with `CONNECTION_STALE`: no
daemon is asked. An answer carries the binding it ran under and is drawn only when that is the
screen's, and a daemon's refusal that comes back after a move is withheld too, words and all. A
change sent before a move and settled after it is reported as unknown, not as not made, because the
daemon it was written for may have made it.

## Not built

- **Pages.** There is no page editor, and none is planned here (#1407).
