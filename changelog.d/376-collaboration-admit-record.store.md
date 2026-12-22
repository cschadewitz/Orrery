A run admitted as a delegated step in a peer collaboration group records `collaboration` (the
group, and the parent's workspace and peer scope) on its `run.created` event; a release from before
this one reads that log and ignores the field, so it does not serve the bridge for that run. The
parent's delegation receipt keeps the same field, and a release from before this one refuses a
receipt that holds it. Nothing writes either with the `peer-collaboration` flag off.
