- **engine:** A run can be admitted with a turn limit that it shares with its child runs (#2443,
  incubating flag `one-off-workflows`, which also needs `coordinator`). Every prompt sent to an
  agent counts, retries and follow-ups included. At the limit the run pauses before its next prompt
  and asks whether to go on for the same number of turns again or stop. The count survives a
  restart, and an unattended run stops at the limit.
