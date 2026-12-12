- **daemon:** A coordinator watch can follow a run on a linked daemon (#1900, incubating flag
  `coordinator`; no protocol change). `watch_run` takes a `daemon` the thread has approved (the first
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
