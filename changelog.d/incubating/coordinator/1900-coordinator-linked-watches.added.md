- **daemon:** A coordinator watch can follow a run on a linked daemon (#1900, incubating flag
  `coordinator`; no protocol change). `watch_run` takes a `daemon` the thread has approved (the first
  use is a card, never one from a watch's turn, and only through the owner's own link). The run's public
  events are polled every 30 seconds on a verified connection of its own, with the link's binding
  checked before each call. A daemon that cannot be reached is recorded once as unreachable, with when
  it was last heard, polled with backoff, and never reported as the run finishing; when it answers
  again the run is read on from the watch's cursor, so each event fires once. The watch ends after 6
  hours unreachable, or at once when the link, its owner, its store or the thread's approval changes,
  or when an app relay ends. Every fire is rechecked against the owner's credential and the link's
  ownership when it is recorded, at wake and synchronously at dispatch.
