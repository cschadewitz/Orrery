- **daemon:** A coordinator watch can follow a run on a linked daemon (#1900, incubating flag
  `coordinator`; with 2.91's thread view, before a release carried it). `watch_run` takes a `daemon` the thread has approved (the first
  use is a card, never one from a watch's turn, and only through the owner's own link). The run's public
  events are polled every 30 seconds on a verified connection of its own, with the link's binding,
  the owner's credential and grant, the link's ownership and the thread's approval checked before
  each page is sent. A poll whose pages the log keeps moving under stops after three restarts and
  says so: it acts only on the events it read in order, records no recovery, backs off and reads on
  from there. A daemon that cannot be reached is recorded once as unreachable, with when
  it was last heard, polled with backoff, and never reported as the run finishing; when it answers
  again the run is read on from the watch's cursor, so each event fires once. The watch ends after 6
  hours unreachable, or at once when the link, its owner, its store or the thread's approval changes,
  or when an app relay ends. Every fire is rechecked against the owner's credential and the link's
  ownership when it is recorded, at wake and synchronously at dispatch.
  On the thread view (2.91) such a watch carries its `daemon` and, while unreachable, `link` (since
  when, and when last heard); it ends `unreachable` (state `ended`), `link-changed` or `relay-ended`
  (state `withheld`). The app's watch row says which daemon it is on and when it went unreachable, and
  names its run without opening it on the focused daemon. The owner's cancel ends it and stops its polls.
