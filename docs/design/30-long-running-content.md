# Long-running content

Runs last hours and produce output measured in megabytes. Four patterns carry this, and they
are shared by the run tree, the event timeline and the agent output pane.

## Virtualisation

Every list in the app is virtualised above 200 rows: the run tree, the timeline, the output
pane, the plan table, the journal. Rows are a fixed height (`row-comfortable` or
`row-compact`), which is what makes fixed-height virtualisation possible and is a reason the
density toggle changes a token rather than letting rows size to content. A row whose content
would wrap truncates with an end ellipsis, and the full string is in the detail pane; a tooltip
is never the only way to it. A cut label also carries its whole text in `title` (RULES.md
rule 15), so a pointer can read it in place — an inspector's title, a rule's sentence, a graph
node's name. **Ids are the exception.** A row shows an id as its token — the kind's glyph and
the last six characters (`ObjectId`) — and the token carries the whole id in its `title`,
because an id is the one string a person routinely needs whole while looking at the row: to
paste into a CLI, a log search or a bug report. It is also in the object header's **Copy id**,
the detail pane and the palette's matching.

The scrollbar carries a **minimap of status**: a 4px gutter with a tick in the status colour
for every failed, waiting or blocked row in the whole list, not just the rendered window. It
is the only way to know that something is wrong 4,000 rows below. A click on a tick goes to its
row. Ticks too close together for a target of `hit-min` each share one, which names how many rows
it is for and opens a menu of them.

## Sticky context

The header of the current section stays pinned while its content scrolls: in the run tree, the
ancestor chain of the topmost visible row; in the timeline, the current step; in the output
pane, the current tool call. The sticky element takes `shadow-sticky` only while something is
scrolled beneath it. Past six levels of nesting the run tree stops indenting and relies on the
sticky ancestor chain, so a deeply nested step never starts 200px from the left edge.

## Following without losing your place

Streaming panes have two modes and one rule.

- **Following** — pinned to the bottom, new output scrolls in. The mode is shown by a
  `status-running` caret at the end of the stream.
- **Held** — the person has scrolled up. Following stops *immediately*, and a
  **Jump to latest** button appears at the bottom edge showing how many lines have arrived
  since (`↓ 412 new lines`). Nothing scrolls under the reader's eyes, ever.

The rule: scrolling away never discards buffered content, and returning to the bottom by any
means (the button, `End`, `G`) re-enters following. A finished run opens in held mode at the
top of the failing step if there is one, otherwise at the top.

## Buffering and trimming

The renderer keeps the last 50,000 **events** of a step's output in memory and the full log on
disk. When the buffer trims, a marker row in `ink-tertiary` says so and offers **Load earlier
output**, which pages backwards from disk. The app never silently shows a partial log.

Events, not lines, because a step's output *is* its `agent.update` events: there is no
separate log file, and `runs.events` pages over them with a `stepRunId` filter rather than a
method of its own (#158). One `agent.update` can render many lines, so 50,000 events is a
larger buffer than 50,000 lines, not a smaller one. The reason to count them this way is that
the trim boundary has to be addressable: **Load earlier output** pages backwards with that
event's cursor, and a line boundary is not a thing the wire can name.

Long single lines (a base64 blob, a minified bundle) are collapsed at 2,000 characters to a
`… 84,102 more characters` affordance rather than wrapped, because one such line can otherwise
own a screen. The glyph is `…` (U+2026), the bundled ellipsis — not the midline `⋯` (U+22EF)
this line used to ask for, which no bundled face carries and which would therefore have
fallen through to the OS in exactly the way #194 exists to catch. Bundling U+22EF instead is
a legitimate alternative; it is not a thing to reach for without adding it to
`tools/font-build/build-fonts.js` first.

## Artifact text is raw; pictures and media are shown

An artifact body that is text is shown as the text Orrery stored, in `mono-log`, with no rendered
view and no toggle (#245, decided in v0.5.0). Three reasons, any one of which would do: the body is
machine output (rule 8), so a rendered page of prose would misstate what it is; agents write
the bodies, so a renderer would be rendering untrusted input inside the app's own process
and would need a sanitiser that `packages/app` has chosen not to depend on; and a body that
is never turned into markup can never fetch the remote link or image it mentions. The front
matter is parsed and shown as fields above the body; everything below it is verbatim. HTML is
text like any other. If a rendered view is ever wanted, that is a new issue naming the sanitising
renderer, not a toggle added to this panel.

A picture, a recording and a video are not text, and saying so in a sentence told a person
nothing they wanted to know. They are shown (#2538), by one component, `FilePreview`
(`renderer/src/files/`), which knows files and nothing about artifacts:

- **What it is shown as comes from its media type**, never from its name. A type Chromium does not
  draw, a PDF included, is a card with the file's name, type and size.
- **Nothing in a file runs.** A picture is the `src` of an `img` and nothing else, where an SVG's
  script does not run and its links are not followed. The page holds an address that only the
  app's main process can turn into a file, and gives it back when it stops showing it.
- **An SVG is both**, so the panel has a **Picture** / **Text** switch for it. Text is the raw
  body, and comparing two versions of it as text is the ordinary diff.
- **Nothing moves when it arrives.** A picture's size is not known before it has loaded, so a
  picture and a video stand in a frame of one height (`file-frame-height`) from the first render.
  **Fit**, the default, shows the whole picture and never enlarges it; **Actual size** scrolls
  inside the same frame, with the arrow keys as well.
- **Nothing plays by itself.** A recording loads its metadata and waits. Under reduced motion a
  picture whose type can hold an animation (GIF, WebP, AVIF, APNG, SVG) is not drawn until
  **Show moving picture** is pressed. The page cannot read a picture's bytes, so this goes by the
  type: a still WebP is asked about too, and an animation sent as `image/png` is not caught.
- **A transparent picture stands on `picture-ground`**, white in both themes: most diagrams are
  drawn in dark ink for a page and would vanish on a dark surface.
- **Two versions are compared side by side**, under one size control, each captioned with its
  version.

It says nothing for the first 400 ms, so a file that is already here never flashes a message; then
**Loading the file**. What it cannot show is one sentence in the frame: the daemon's own when it
will not send the file, or that the file could not be reached, with **Try again**, which opens it
afresh. A picture that was described and then did not load says both things it could be, because
the page cannot tell a lost connection from bytes it cannot read.

**What can be done with a file** (#2542) is one row under its name, the same for a preview and for
an artifact's text: **Open**, **Save** (to Downloads), **Save as…**, **Copy** for a PNG or JPEG, and
**Drag out**. The page only names the file and the action; the main process does the rest.

- **Open** gives the system's program a read-only copy, and the row says that changes to it do not go
  back to the run. Only a list of types is opened, by type and by name together
  (`packages/app/src/file-types.ts`): pictures but not SVG, audio, video, PDF, plain text, Markdown,
  CSV, JSON, and office files without macros. A CSV with a field a spreadsheet would run as a formula
  is not opened. For anything else **Open** is off, and one sentence says that the file can be saved.
- **Save** never replaces a file: a taken name becomes `plot (1).png`, and the row names the result.
  Only the system's own question in **Save as…** lets a file be replaced.
- **Drag out** needs the file on this computer first. It is fetched when the pointer comes over the
  handle or the picture, up to 25 MiB, and otherwise when either is pressed. A person who drags too
  early is told that the file is coming, and again when it can be dragged.
- **Nothing is said for the first second.** Then the status bar has the file's name, the bytes that
  are here out of all of them, and **Cancel**, and no percentage (rule 12). A failure is told in the
  row, or in the status bar when its file is not on screen any more.

**The files of a run** (#2544) are a section of the run's page, open, and of each step's, closed. It
lists what the steps delivered, what agents returned, what the run's file tools wrote and what git calls
new or changed since the run began. It is not a view of the folder.

- **Pictures are tiles of one size** (`--file-tile`), every other file is a row of `--row-h` under them, in
  one scroller. A tile fetches its picture while it is on screen, whole, because there are no small
  versions; one over 10 MiB says its size instead, and one that may move says so under reduced motion.
- **It says what it does not have**: that files in the run's folder are withheld from this app, or the
  daemon's sentence for why some may be missing. Both stand over the list and in the empty state, whose
  title is then "No files listed" and not "No files".
- **The filter**, by name or folder and by kind, is over the files read so far, and the count says so:
  "3 of the first 200 files". The next page is read as the end of the list comes near.
- **It follows a live run** with one listing at a time and a pause between two, and not while it is
  closed, scrolled away or in a window that is not shown.
- **Save all** takes every file, not only the filtered ones, into a folder chosen in the system's dialog,
  each in the folder it was in. A taken name becomes `plot (1).png`; nothing is replaced. More than 500
  files or 1 GiB is asked about first. The status bar counts ("Saving 12 of 340 files") with **Cancel**,
  and the section then says how many were saved and how many were not, and names up to 100 of those with
  the reason.

A file that opened from this computer because its daemon could not be asked (#2546) has one line
under its name: **Kept on this computer · last checked 14:02:31**, an absolute time, because the app
is not connected. Once the daemon has been asked, the line goes and the picture stays; if it is no
longer that file, the picture closes and the frame says what the daemon says now. Only a run whose
record is already in the window can be opened this way: the record itself is not kept.

**A file in a run's workspace is kept current while its run works** (#2545), as long as a person can
see it: the preview is in view and the window is not hidden. The app asks the daemon soon after a tool
call that names the file, and otherwise after 2 seconds and then less and less often, up to every 30.
When the run ends it asks once more. One line under the file says that it updates, and what is shown
when that is not the newest version.

- **A picture changes in one step.** The new version is fetched whole, checked and decoded before it
  takes the old one's place, in the same frame and at the same size choice. One that is cut off or
  cannot be decoded is not shown: the old picture stays, and the line says that the newest version may
  be half written. A cut-off BMP or ICO is not noticed.
- **A recording or a video never changes by itself.** The line has **Newer version**, which shows it.
- **Text is shown as it is stored,** in `mono-body`, at most its last 1 MiB, which the line with the
  type and size then says. While the run works it follows the end. A person who scrolled up keeps what
  they read, and the button back to the end says how many lines are new.
- **A file that is gone** or is not sent any more stays as it was last shown, with one line that says
  so. One that the daemon now withholds for a protected value is taken off the screen.

A daemon without the `files.*` methods gets the panel as it was: the reason, in words, where the
body would have been.

## Files opened from where they are named

An agent's output, its tool calls, an approval, a coordinator's answer and a peer message all name
files. Behind the incubating flag `remote-files`, a file of the run opens from there in the docked
panel, at its line when one is given (#2541). One function does it, `openFile`
(`renderer/src/files/open-file.ts`), and the panel is the same `FilePreview`.

**What becomes a link is decided from the text alone** (`renderer/src/files/path-tokens.ts`), and
only for the rows that are drawn:

- **In free text**, a token in clear path form: absolute and inside the run's workspace, or relative
  with a slash and a file extension, with `:line` or `:line:column` after it. A bare word, a URL, a
  path with `..` in it and a path outside the workspace stay text. A line has at most 20 links.
- **In what a tool reported as a path** (a call's `locations`, a parameter that is a path), also a name
  alone, such as `README.md`.

It is a rule about text, so a link is no promise that the file exists. Nothing is asked of the daemon
until a person points at one, or has the focus on it, for 300 ms, or opens it; then the daemon decides,
and a file it does not have is one sentence in the panel. A credential without `files.read`, or a
daemon without the `files.*` methods, leaves every path as text.

**The words are the agent's, so they are only words.** A link is a button around a text node, and the
text is the path that is opened: there is no other target behind it. A token with a control,
bidirectional or other invisible character in it is not a link.

**An update's pictures are a strip of four rows** in the output, under its lines, whether they have
loaded or not, so the log keeps its fixed heights and nothing jumps. A strip has at most three
items and then `2 more`, which is a menu. A picture is fetched once it has been on screen for 150 ms. A
recording, a picture over 8 MiB, and under reduced motion one that may move, are a card with a name.
A picture that was not kept is its sentence, as a line of the output.

**The selected row has a menu** (`…`): **Open**, **Copy path** and **Copy link** for each file on it.
**Copy link** gives an `orrery://file/…` URL
([deep links](10-information-architecture.md#deep-links)). Closing the file puts focus back where it
was when the file was opened: on the row, the message or the card.

In a coordinator's answer a relative path is a link only when the tool calls of that turn name exactly
one run, and the link's title says which run is meant. In a peer message it is one when the sender's
run and step are known.

Artifact metadata follows `artifact.recorded` through the shared `event.appended` stream:
the mounted step's Produced chips refresh for its run and producing step, and the panel's
version list refreshes for its run and artifact name. Reads are serialized, with one pending
refresh for events overlapping a read. Existing choices stay visible while refreshing; a
late or invalidated response cannot replace the current query's metadata. New versions
never change the selected historical version or comparison, or reread immutable bodies.
Metadata read failures stay visible beside the version choices, with their code and message;
they never replace a successfully loaded body or diff. A later matching event can retry the
metadata read through the same bounded refresh path.

## Rules and guides are borders, not glyphs

`mono-log` stays at **12px/18px**. The tight line height is the reason a screen of log is
worth scrolling, and it is what the whole pattern above is built on: fixed-height
virtualisation, the buffer size, the number of lines a failing step shows without scrolling.

The cost, found on `#type` and filed as #212, is that box-drawing verticals do not join at
that line height. A 12px glyph in an 18px line box leaves 6px of leading between one `│` and
the next, so a continuous guide drawn with `│` or `├─` reads as a dashed one. Loosening the
line height until the glyphs meet would trade the reason for the line height against the
appearance of a guide, on every surface that uses `mono-log`.

So neither: **the structure is drawn with CSS borders.** A guide down a nested subtree is a
hairline `border-left` (`orrery-tree-guide`), the seam either side of a timeline marker is a
hairline `border-top` on a pseudo-element (`orrery-timeline-rule`), and a step frame is a
bordered box. The system already draws every other separator that way — a hairline in
`border-hairline` — so the guides are not a special case, they were the exception. A border
is continuous by construction, scales with the pane rather than the glyph, and can be
coloured and dashed as a state without touching the text.

Box-drawing characters stay in the character stream itself: output an agent produced, a
`tree` command's output, a diff. That is content, not chrome, and it is rendered as it
arrived. The `#type` proof surface draws its frame with real U+2500–257F glyphs on purpose —
it is proving the bundled faces carry them on the same advance width — so the verticals on
that page show the gap. That is the finding, not a defect, and the page says so.

## Time

Absolute times in `mono-id` for anything a person may need to correlate with another tool;
relative times in `caption` for recency ("14:02:31 · 6m ago"). Durations are rendered to two
units at most (`1h 12m`, `4.2s`). A duration that is still accruing ticks at 1Hz and no faster.
