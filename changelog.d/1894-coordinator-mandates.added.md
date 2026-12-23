- **daemon:** Coordinator mandates (#1894, protocol 2.88, experimental flag `coordinator`): the agent
  may ask for a bounded standing approval with `request_mandate`, always shown as a card. The person
  approves it, optionally narrowing its count or time. A mandate names its tools, the exact
  workflows and runs it covers, a use count and an expiry, within the `coordinator.mandates` config
  (at most 200 uses and 168 hours; `maxActions: 0` turns mandates off). A covered call is made
  without a card, as the person who granted the mandate, rechecked at execution against that
  person's current credential and the mandate's state, and recorded with `via.mandate`; anything
  else falls back to a card. A mandate never covers permission answers, input revisions,
  continuations or publishing a draft. `coordinator.mandates.list` and `coordinator.mandates.revoke`
  show and end them; stopping the coordinator or closing the thread ends them too.
- **app:** A mandate request's card lists its whole scope and limits: every tool, workflow id and
  run id, the most actions and how long it lasts. It says when its run tools may also act on runs
  its own starts create later. A request the app cannot show in full offers Deny only.
