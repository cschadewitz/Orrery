- **store:** A store lock's holder now refreshes a heartbeat on its owner token, and a writer
  that times out waiting (`STORE_LOCK_TIMEOUT`) reports in `details.holder` where the holder ran
  (this host, another container, another machine or another host) and whether its heartbeat was
  still moving. A silent heartbeat is evidence for a person and never clears a lock. On Linux a
  holder in another container that shares this host name, or on another machine with the same
  host name, is no longer judged by a process id that means nothing here: its lock is left in
  place, as one from another host already was.
