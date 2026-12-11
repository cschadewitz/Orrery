- **app:** With the `agent-ui` flag on, the app has a Views surface (#1971), the eighth in the
  rail at `⌘8`, listed only when the daemon offers `ui.views.list`. It lists a person's views
  (pinned, drafts, then the rest) beside the open one, and its header holds Revisions (look at
  any held revision, Use this revision), Keep, Pin, Unpin, Rename and Delete, which is
  confirmed on the row. A draft or a proposed revision from an agent is labelled as an agent's
  and never becomes what the person sees until they choose it. `orrery://view/<id>` and
  `?rev=<n>` open a view, and the palette lists pinned views. What the surface shows belongs
  to the daemon and the grant of access it was read under: on a switch of daemon or a new
  grant it is cleared and read again, and a choice made on a screen from before is refused
  with nothing changed. Each read names the connection its screen is drawn for, and is
  refused before any daemon is asked when the app has already moved to another. New in the
  design system: the `view` object kind, the `StateView` kinds `no-access`, `not-found` and
  `unavailable`, and the token `views-list-width`. With the flag off the app has its seven
  surfaces and nothing else changes.
