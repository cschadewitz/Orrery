- **daemon:** With the `project-memory` flag on as well, a coordinator thread uses project memory
  as its long-term memory (#1905). A session that opens fresh is primed with the same brief a step
  gets, and the thread's journal records only the brief's digest, entries and size
  (`memory.briefed`), never its text. The brief is sent only if, when the prompt is dispatched, the
  owner's credential still holds `memory.read` and the brief's scope is unchanged; otherwise the
  prompt goes without it and the journal records `memory.withheld`. The coordinator can call
  `memory_search`, a read over what the brief could draw on, and `memory_propose`, which only
  proposes a note: an audited private pending write that waits in the memory review for the
  thread's owner to accept it, whatever `memory.admission` says. Both follow the same opt-ins as
  steps (`memory.search`, `memory.marks`), need the owner's current `memory.read` or
  `memory.write`, and act on this daemon's memory only, never a linked daemon's.
  `memory_propose` is off under `coordinator.approvals.mutate: deny`.
