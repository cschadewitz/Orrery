- **engine:** Each agent step is told what project memory holds for it (#1396): a brief composed
  from the entries its run may read, pinned core first, then notes ranked by place, kind, trust
  and recency, within a token budget (`memory.briefTokens`, 1,500 by default). Each line shows the
  entry's kind, trust, age and source. Private entries need `memory.privateEntries`. A template
  that never mentions memory gets the brief after its task, and one may place it with
  `{{ memory }}`. The step's turn event records the entry ids and the brief's hash, never its text.
  Nothing is composed while the `project-memory` flag is off.
