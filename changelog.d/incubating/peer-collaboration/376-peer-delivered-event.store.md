A run with peer collaboration on records a new step event, `agent.peer.delivered` (ids, counts
and the delivery mode; never a message body). A release from before this one cannot read a run
log that holds it. Nothing writes it with the `peer-collaboration` flag off.
