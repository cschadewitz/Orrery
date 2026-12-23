A run with peer collaboration on records a new step event, `agent.peer.delivered` (ids, counts
and the delivery mode; never a message body). A release from before this one cannot read a run
log that holds it. Nothing writes it with the `peer-collaboration` flag off.
To try peer collaboration and still be able to return to 0.9.1, use a disposable workspace. Turning
the experiment off later does not remove what it already wrote, and 0.9.1 cannot read those records.
