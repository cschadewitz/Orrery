- **engine:** An agent's last permission decision in a run is no longer sometimes missing from the run's log
  (#1815). A step now waits for the decisions it recorded before it ends; before, a run could finish first
  and the record was dropped.
